//! Per-symbol state of the A-share module: the bars kept in memory with their revisions
//! ([`BarBook`]) and the fetch bookkeeping of the symbol ([`SymbolState`]).
//!
//! | A bar arrives | Result ([`Applied`]) | Pushed |
//! |---|---|---|
//! | first time | `New`, revision 1 | yes |
//! | prices, volume or completion changed | `Changed`, revision + 1 | yes |
//! | content changed after it was complete (a source correction) | `Revised`, revision + 1 | yes |
//! | nothing changed | `Same` | no |
//!
//! A bar that was complete stays complete ([`revise`], also used for the bars of a history
//! fetch, which go to the store only). Memory keeps the bars of the current and the previous
//! trading day of each symbol (at most [`MAX_BARS`]): enough for catch-up, the previous close and
//! the gap check. Stored bars come back with [`BarBook::restore`], keeping their revisions, so
//! that a restart neither pushes them again nor numbers their changes from 1.
//!
//! Each kept bar remembers the rank of the source that gave it in the module's chain (0 the
//! primary; none for a source outside the chain), or [`AUTHORITY_RANK`] for an exchange source
//! (`sse`, [`crate::config::SourceKind::is_authority`]). Who may change a complete bar
//! ([`may_revise`]; a forming bar any source may change):
//!
//! | The answer's source | May change a complete bar of |
//! |---|---|
//! | the exchange source ([`AUTHORITY_RANK`]) | any source, itself included |
//! | the primary (rank 0) | any source of the chain, itself included (its own corrections), or one outside the chain; never the exchange source |
//! | a fallback of rank k | a source ranked below it (rank > k), or one outside the chain; never the exchange source |
//!
//! So the primary fixes the complete bars a fallback gave, a fallback fixes those of the
//! fallbacks after it, the last one never changes a complete bar of the sources before it, and
//! no source of the chain changes a bar the exchange gave. The exchange's bars come in through
//! [`BarBook::authorize`]: a bar that differs is revised, an identical one relabeled (the next
//! revision, the exchange's rank, the same values), a missing one inserted.
//!
//! Each symbol also tracks its one-off history fetch ([`HistoryStatus`]): off, waiting for the
//! comparison with the store, due (at once or after a failed attempt), running, or done; and its
//! tier in the order of a round, which the core hands over from the subscription registry.

use std::collections::BTreeMap;

use kunlun_common::market::Exchange;
use kunlun_common::quote::cna::CnaBar;

use super::source::Normalized;
use crate::config::DEFAULT_SUBSCRIBER_TIER;

/// Most bars kept per symbol (two trading days of 5-minute bars).
pub const MAX_BARS: usize = 96;
/// Rank of a bar an exchange source gave: above every source of the chain, which holds at most
/// four ranks.
pub const AUTHORITY_RANK: u8 = u8::MAX;

/// A bar kept in memory with its trading day and the rank of its source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredBar {
    /// The bar with its current revision.
    pub bar: CnaBar,
    /// Trading day (`YYYYMMDD`).
    pub trading_day: u32,
    /// Rank of the source that gave it in the module's chain (0 the primary), or
    /// [`AUTHORITY_RANK`] for an exchange source; `None` for another source outside the chain.
    pub rank: Option<u8>,
}

/// Whether an answer of the source of rank `by` may change a complete bar the source of rank
/// `stored` gave (`None`: a source outside the chain; [`AUTHORITY_RANK`]: an exchange source);
/// see the module documentation.
pub fn may_revise(stored: Option<u8>, by: u8) -> bool {
    if by == AUTHORITY_RANK {
        return true;
    }
    stored != Some(AUTHORITY_RANK) && (by == 0 || stored.is_none_or(|s| s > by))
}

/// What [`BarBook::authorize`] did with a bar of the exchange source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Authorized {
    /// No bar with its end was kept: inserted with revision 1.
    Inserted,
    /// The kept bar held other values or was not complete: the exchange's values, the next
    /// revision.
    Changed,
    /// The kept bar held the same values and was complete, from another source: the next
    /// revision under the exchange's rank, the values unchanged.
    Relabeled,
    /// The kept bar was already the exchange's, with the same values.
    Same,
}

impl Authorized {
    /// Name for counters and logs.
    pub const fn as_str(self) -> &'static str {
        match self {
            Authorized::Inserted => "inserted",
            Authorized::Changed => "changed",
            Authorized::Relabeled => "relabeled",
            Authorized::Same => "same",
        }
    }
}

/// What [`BarBook::apply`] did with a bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Applied {
    /// First time seen.
    New,
    /// Content or completion changed.
    Changed,
    /// Content of a complete bar changed.
    Revised,
    /// Nothing changed.
    Same,
}

/// The bars of one symbol, by end time.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BarBook {
    bars: BTreeMap<i64, StoredBar>,
}

/// Whether two bars hold the same prices (as strings) and volume.
pub(crate) fn same_content(a: &CnaBar, b: &CnaBar) -> bool {
    a.open == b.open && a.high == b.high && a.low == b.low && a.close == b.close && a.volume == b.volume
}

/// What a bar `new` (its revision not set) does to the kept bar `old` with the same end: the
/// table of the module documentation. Returns what happened and, unless nothing changed, the bar
/// to keep with its revision.
pub fn revise(old: Option<&CnaBar>, new: CnaBar) -> (Applied, Option<CnaBar>) {
    let Some(old) = old else {
        return (Applied::New, Some(CnaBar { rev: 1, ..new }));
    };
    let was_final = old.is_final;
    if same_content(old, &new) {
        if was_final || !new.is_final {
            return (Applied::Same, None);
        }
        return (
            Applied::Changed,
            Some(CnaBar {
                is_final: true,
                rev: old.rev + 1,
                ..old.clone()
            }),
        );
    }
    let bar = CnaBar {
        is_final: was_final || new.is_final,
        rev: old.rev + 1,
        ..new
    };
    (if was_final { Applied::Revised } else { Applied::Changed }, Some(bar))
}

impl BarBook {
    /// Apply a normalized bar of the source of rank `rank`; returns what happened and, unless
    /// nothing changed, the bar with its new revision, which then names that source. The caller
    /// asks [`Self::may_change`] first.
    pub fn apply(&mut self, n: Normalized, rank: u8) -> (Applied, Option<CnaBar>) {
        let end = n.bar.bar_end_us;
        let (applied, bar) = revise(self.bars.get(&end).map(|b| &b.bar), n.bar);
        if let Some(b) = &bar {
            self.bars.insert(
                end,
                StoredBar {
                    bar: b.clone(),
                    trading_day: n.trading_day,
                    rank: Some(rank),
                },
            );
            self.cap();
        }
        (applied, bar)
    }

    /// Whether an answer of the source of rank `by` may change the bar ending at `end_us`: a bar
    /// not kept or still forming always, a complete one by [`may_revise`].
    pub fn may_change(&self, end_us: i64, by: u8) -> bool {
        self.bars
            .get(&end_us)
            .is_none_or(|b| !b.bar.is_final || may_revise(b.rank, by))
    }

    /// Apply a complete bar of the exchange source (see the module documentation); returns what
    /// happened and, unless it was the same, the bar to keep and send with its revision, kept
    /// under [`AUTHORITY_RANK`].
    pub fn authorize(&mut self, n: Normalized) -> (Authorized, Option<CnaBar>) {
        let end = n.bar.bar_end_us;
        let (applied, bar) = match self.bars.get(&end) {
            None => (
                Authorized::Inserted,
                CnaBar {
                    rev: 1,
                    is_final: true,
                    ..n.bar
                },
            ),
            Some(old) if old.bar.is_final && same_content(&old.bar, &n.bar) => {
                if old.rank == Some(AUTHORITY_RANK) {
                    return (Authorized::Same, None);
                }
                (
                    Authorized::Relabeled,
                    CnaBar {
                        rev: old.bar.rev + 1,
                        ..old.bar.clone()
                    },
                )
            }
            Some(old) => (
                Authorized::Changed,
                CnaBar {
                    rev: old.bar.rev + 1,
                    is_final: true,
                    ..n.bar
                },
            ),
        };
        self.bars.insert(
            end,
            StoredBar {
                bar: bar.clone(),
                trading_day: n.trading_day,
                rank: Some(AUTHORITY_RANK),
            },
        );
        self.cap();
        (applied, Some(bar))
    }

    /// Put back a stored bar that the source of rank `rank` gave: kept when no bar with its end
    /// is in memory, or only an older revision. Returns whether it was kept.
    pub fn restore(&mut self, bar: CnaBar, trading_day: u32, rank: Option<u8>) -> bool {
        let end = bar.bar_end_us;
        if self.bars.get(&end).is_some_and(|b| b.bar.rev >= bar.rev) {
            return false;
        }
        self.bars.insert(end, StoredBar { bar, trading_day, rank });
        self.cap();
        true
    }

    fn cap(&mut self) {
        while self.bars.len() > MAX_BARS {
            self.bars.pop_first();
        }
    }

    /// Number of bars kept.
    pub fn len(&self) -> usize {
        self.bars.len()
    }

    /// Whether no bar is kept.
    pub fn is_empty(&self) -> bool {
        self.bars.is_empty()
    }

    /// End of the oldest bar kept.
    pub fn oldest_end(&self) -> Option<i64> {
        self.bars.keys().next().copied()
    }

    /// The newest bar.
    pub fn newest(&self) -> Option<&StoredBar> {
        self.bars.values().next_back()
    }

    /// Whether the bar ending at `end_us` is kept and complete.
    pub fn is_final_at(&self, end_us: i64) -> bool {
        self.bars.get(&end_us).is_some_and(|b| b.bar.is_final)
    }

    /// End of the newest complete bar.
    pub fn newest_final_end(&self) -> Option<i64> {
        self.bars
            .values()
            .rev()
            .find(|b| b.bar.is_final)
            .map(|b| b.bar.bar_end_us)
    }

    /// Bars ending after `since_us` (exclusive), oldest first, at most `limit`; with whether more
    /// were left out.
    pub fn after(&self, since_us: i64, limit: usize) -> (Vec<&StoredBar>, bool) {
        let all: Vec<&StoredBar> = self.bars.range(since_us.saturating_add(1)..).map(|(_, b)| b).collect();
        let truncated = all.len() > limit;
        (all.into_iter().take(limit).collect(), truncated)
    }

    /// Bars of trading day `day`, oldest first.
    pub fn of_day(&self, day: u32) -> Vec<&StoredBar> {
        self.bars.values().filter(|b| b.trading_day == day).collect()
    }

    /// Every bar, oldest first.
    pub fn all(&self) -> impl Iterator<Item = &StoredBar> {
        self.bars.values()
    }

    /// The newest bar of a trading day before `day`.
    pub fn newest_before_day(&self, day: u32) -> Option<&StoredBar> {
        self.bars.values().rev().find(|b| b.trading_day < day)
    }

    /// Drop the bars of trading days before `day`.
    pub fn keep_from(&mut self, day: u32) {
        self.bars.retain(|_, b| b.trading_day >= day);
    }
}

/// Where a symbol's one-off history fetch stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum History {
    /// No history fetch: no store, or `history_bars = 0`.
    Off,
    /// Active, not yet compared with the store.
    Unchecked,
    /// The store does not cover the window: fetch at or after this time (UTC unix microseconds).
    Due(i64),
    /// The comparison or the fetch is running.
    Running,
    /// Covered by the store, or fetched in this run.
    Done,
}

impl History {
    /// Name for views.
    pub const fn as_str(self) -> &'static str {
        match self {
            History::Off => "off",
            History::Unchecked => "unchecked",
            History::Due(_) => "due",
            History::Running => "running",
            History::Done => "done",
        }
    }

    /// Whether the fetch is still to come (`Unchecked`, `Due` or `Running`).
    pub const fn pending(self) -> bool {
        matches!(self, History::Unchecked | History::Due(_) | History::Running)
    }
}

/// The history fetch of one symbol: its state and what the last comparison and fetch found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryStatus {
    /// State.
    pub state: History,
    /// Bars the store held inside the window at the last comparison.
    pub stored: Option<u32>,
    /// Failed fetches since the last success.
    pub failures: u32,
    /// Reason of the last failure.
    pub last_error: Option<String>,
    /// Start of the last completed fetch (UTC unix microseconds).
    pub fetched_us: Option<i64>,
    /// Bars that fetch returned.
    pub bars: u32,
    /// Bars it wrote to the store (new or revised).
    pub written: u32,
    /// End of the oldest bar it returned.
    pub earliest_us: Option<i64>,
    /// End of the newest bar it returned.
    pub latest_us: Option<i64>,
}

impl Default for HistoryStatus {
    fn default() -> Self {
        Self {
            state: History::Off,
            stored: None,
            failures: 0,
            last_error: None,
            fetched_us: None,
            bars: 0,
            written: 0,
            earliest_us: None,
            latest_us: None,
        }
    }
}

/// Fetch bookkeeping and bars of one symbol.
#[derive(Debug, Clone)]
pub struct SymbolState {
    /// Exchange of the symbol.
    pub exchange: Exchange,
    /// Price scale of the instrument.
    pub price_scale: u8,
    /// Bars in memory.
    pub bars: BarBook,
    /// Start of the last fetch (UTC unix microseconds).
    pub last_fetch_us: Option<i64>,
    /// End of the last fetch that the source answered properly.
    pub last_success_us: Option<i64>,
    /// Outcome name of the last fetch.
    pub last_outcome: &'static str,
    /// Name of the source that answered the last fetch.
    pub last_source: &'static str,
    /// Fetches made.
    pub fetches: u64,
    /// Whether the source reported the symbol unknown.
    pub unknown: bool,
    /// Rounds still skipped before an unknown symbol is asked for again.
    pub unknown_skip: u32,
    /// Consecutive answers without bars.
    pub empty_streak: u32,
    /// Freshness deadline of the symbol's price (UTC unix microseconds).
    pub fresh_until_us: Option<i64>,
    /// Start of the fetch that last brought bars.
    pub fetched_us: i64,
    /// Whether the stored bars were loaded (once per symbol and run).
    pub seeded: bool,
    /// The one-off history fetch.
    pub history: HistoryStatus,
    /// Tier in the order of a round (1 first; see [`super::schedule::round_order`]).
    pub tier: u8,
}

impl SymbolState {
    /// A symbol never fetched, in the default tier of a subscriber.
    pub fn new(exchange: Exchange, price_scale: u8) -> Self {
        Self {
            exchange,
            price_scale,
            bars: BarBook::default(),
            last_fetch_us: None,
            last_success_us: None,
            last_outcome: "-",
            last_source: "-",
            fetches: 0,
            unknown: false,
            unknown_skip: 0,
            empty_streak: 0,
            fresh_until_us: None,
            fetched_us: 0,
            seeded: false,
            history: HistoryStatus::default(),
            tier: DEFAULT_SUBSCRIBER_TIER,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: i64 = 1_793_583_300_000_000;

    fn n(end: i64, close: &str, volume: u64, is_final: bool, day: u32) -> Normalized {
        Normalized {
            bar: CnaBar {
                bar_end_us: end,
                open: "10.00".into(),
                high: "10.20".into(),
                low: "9.90".into(),
                close: close.into(),
                volume,
                is_final,
                rev: 0,
            },
            trading_day: day,
            scale_mismatch: false,
        }
    }

    #[test]
    fn revisions_follow_changes() {
        let mut b = BarBook::default();
        let (a, bar) = b.apply(n(T, "10.05", 100, false, 20261102), 0);
        assert_eq!((a, bar.map(|x| x.rev)), (Applied::New, Some(1)));
        assert_eq!(b.apply(n(T, "10.05", 100, false, 20261102), 0).0, Applied::Same);
        let (a, bar) = b.apply(n(T, "10.06", 150, false, 20261102), 0);
        assert_eq!((a, bar.map(|x| x.rev)), (Applied::Changed, Some(2)));
        // Completion alone is a change.
        let (a, bar) = b.apply(n(T, "10.06", 150, true, 20261102), 0);
        assert_eq!(
            (a, bar.clone().map(|x| (x.rev, x.is_final))),
            (Applied::Changed, Some((3, true)))
        );
        assert_eq!(b.apply(n(T, "10.06", 150, true, 20261102), 0).0, Applied::Same);
        // A complete bar stays complete, even when an answer judges it forming.
        assert_eq!(b.apply(n(T, "10.06", 150, false, 20261102), 0).0, Applied::Same);
        let (a, bar) = b.apply(n(T, "10.07", 150, false, 20261102), 0);
        assert_eq!(
            (a, bar.map(|x| (x.rev, x.is_final))),
            (Applied::Revised, Some((4, true)))
        );
        assert_eq!(b.newest_final_end(), Some(T));
    }

    /// Who may change a complete bar, by the rank of the answer's source and of the bar's: the
    /// whole matrix of a chain of three and a source outside it.
    #[test]
    fn the_rank_rule_for_complete_bars() {
        let stored = [Some(0), Some(1), Some(2), None];
        let table: Vec<(u8, Vec<bool>)> = (0..3)
            .map(|by| (by, stored.iter().map(|s| may_revise(*s, by)).collect()))
            .collect();
        assert_eq!(
            table,
            vec![
                (0, vec![true, true, true, true]),
                (1, vec![false, false, true, true]),
                (2, vec![false, false, false, true])
            ]
        );
        // In the book: complete bars of rank 1 and 2, a forming one of rank 0.
        let p = 300_000_000;
        let mut b = BarBook::default();
        b.apply(n(T, "10.05", 100, true, 20261102), 1);
        b.apply(n(T + p, "10.06", 100, false, 20261102), 0);
        b.apply(n(T + 2 * p, "10.07", 100, true, 20261102), 2);
        assert_eq!(
            [0, 1, 2].map(|by| b.may_change(T, by)),
            [true, false, false],
            "rank 1's bar: only the primary fixes it"
        );
        assert_eq!(
            [0, 1, 2].map(|by| b.may_change(T + 2 * p, by)),
            [true, true, false],
            "rank 2's bar: the sources before it fix it"
        );
        assert_eq!(
            [0, 1, 2].map(|by| b.may_change(T + p, by)),
            [true, true, true],
            "a forming bar any source changes"
        );
        assert!(b.may_change(T + 3 * p, 2), "a bar not kept");
        // Rank 1 fixes rank 2's bar and makes it its own.
        assert_eq!(
            b.apply(n(T + 2 * p, "10.08", 100, true, 20261102), 1).0,
            Applied::Revised
        );
        assert_eq!([0, 1, 2].map(|by| b.may_change(T + 2 * p, by)), [true, false, false]);
        // The primary's correction makes the bar its own: the fallbacks leave it alone after it.
        assert_eq!(b.apply(n(T, "10.04", 100, true, 20261102), 0).0, Applied::Revised);
        assert_eq!([0, 1, 2].map(|by| b.may_change(T, by)), [true, false, false]);
        assert_eq!(b.all().map(|x| x.rank).collect::<Vec<_>>(), [Some(0), Some(0), Some(1)]);
        // The same content again keeps the source the bar names.
        assert_eq!(b.apply(n(T + 2 * p, "10.08", 100, true, 20261102), 0).0, Applied::Same);
        assert_eq!(b.newest().map(|x| x.rank), Some(Some(1)));
        // A stored bar of a source outside the chain: every source may fix it.
        let mut r = BarBook::default();
        r.restore(
            CnaBar {
                rev: 2,
                ..n(T, "10.05", 100, true, 20261102).bar
            },
            20261102,
            None,
        );
        assert_eq!([0, 1, 2].map(|by| r.may_change(T, by)), [true, true, true]);
    }

    /// The exchange source above the chain: it changes any complete bar, and no source of the
    /// chain, the primary included, changes one it gave; forming bars still take every answer.
    #[test]
    fn the_exchange_source_outranks_the_chain() {
        let stored = [Some(0), Some(1), Some(2), None, Some(AUTHORITY_RANK)];
        let table: Vec<(u8, Vec<bool>)> = [0, 1, 2, AUTHORITY_RANK]
            .iter()
            .map(|by| (*by, stored.iter().map(|s| may_revise(*s, *by)).collect()))
            .collect();
        assert_eq!(
            table,
            vec![
                (0, vec![true, true, true, true, false]),
                (1, vec![false, false, true, true, false]),
                (2, vec![false, false, false, true, false]),
                (AUTHORITY_RANK, vec![true, true, true, true, true])
            ]
        );
        let p = 300_000_000;
        let mut b = BarBook::default();
        b.apply(n(T, "10.05", 100, true, 20261102), 0);
        b.apply(n(T + p, "10.06", 100, true, 20261102), 2);
        b.apply(n(T + 2 * p, "10.07", 100, false, 20261102), 1);
        // A different bar is revised, an identical one relabeled, a missing one inserted.
        let (a, bar) = b.authorize(n(T, "10.04", 120, true, 20261102));
        assert_eq!(
            (a, bar.map(|x| (x.rev, x.is_final, x.close, x.volume))),
            (Authorized::Changed, Some((2, true, "10.04".to_string(), 120)))
        );
        let (a, bar) = b.authorize(n(T + p, "10.06", 100, true, 20261102));
        assert_eq!(
            (a, bar.clone().map(|x| (x.rev, x.close))),
            (Authorized::Relabeled, Some((2, "10.06".to_string())))
        );
        assert_eq!(bar.map(|x| x.bar_end_us), Some(T + p));
        let (a, bar) = b.authorize(n(T + 3 * p, "10.09", 50, true, 20261102));
        assert_eq!(
            (a, bar.map(|x| (x.rev, x.is_final))),
            (Authorized::Inserted, Some((1, true)))
        );
        // The forming bar takes the exchange's values and completes, even when they are the same.
        let (a, bar) = b.authorize(n(T + 2 * p, "10.07", 100, true, 20261102));
        assert_eq!(
            (a, bar.map(|x| (x.rev, x.is_final))),
            (Authorized::Changed, Some((2, true)))
        );
        assert!(
            b.all().all(|x| x.rank == Some(AUTHORITY_RANK)),
            "the whole day is the exchange's"
        );
        // Again: nothing to change; the chain leaves the bars alone, the exchange still corrects them.
        assert_eq!(
            b.authorize(n(T + p, "10.06", 100, true, 20261102)),
            (Authorized::Same, None)
        );
        assert_eq!([0, 1, 2].map(|by| b.may_change(T, by)), [false, false, false]);
        assert!(b.may_change(T, AUTHORITY_RANK));
        assert_eq!(b.authorize(n(T, "10.03", 120, true, 20261102)).0, Authorized::Changed);
        assert_eq!(b.all().next().map(|x| x.bar.rev), Some(3));
        // A stored bar of the exchange keeps its rank when it comes back.
        let mut r = BarBook::default();
        r.restore(
            CnaBar {
                rev: 4,
                ..n(T, "10.05", 100, true, 20261102).bar
            },
            20261102,
            Some(AUTHORITY_RANK),
        );
        assert_eq!([0, 1, 2].map(|by| r.may_change(T, by)), [false, false, false]);
        assert_eq!(r.authorize(n(T, "10.05", 100, true, 20261102)).0, Authorized::Same);
        let names: Vec<&str> = [
            Authorized::Inserted,
            Authorized::Changed,
            Authorized::Relabeled,
            Authorized::Same,
        ]
        .iter()
        .map(|a| a.as_str())
        .collect();
        assert_eq!(names, ["inserted", "changed", "relabeled", "same"]);
    }

    #[test]
    fn revise_follows_the_table() {
        let stored = CnaBar {
            bar_end_us: T,
            open: "10.00".into(),
            high: "10.20".into(),
            low: "9.90".into(),
            close: "10.05".into(),
            volume: 100,
            is_final: true,
            rev: 3,
        };
        let fresh = |close: &str, is_final: bool| CnaBar {
            close: close.into(),
            is_final,
            rev: 0,
            ..stored.clone()
        };
        assert_eq!(
            revise(None, fresh("10.05", true)),
            (
                Applied::New,
                Some(CnaBar {
                    rev: 1,
                    ..stored.clone()
                })
            )
        );
        assert_eq!(revise(Some(&stored), fresh("10.05", true)), (Applied::Same, None));
        assert_eq!(
            revise(Some(&stored), fresh("10.05", false)),
            (Applied::Same, None),
            "a complete bar stays complete"
        );
        assert_eq!(revise(Some(&stored), fresh("10.06", true)).0, Applied::Revised);
        assert_eq!(revise(Some(&stored), fresh("10.06", true)).1.map(|b| b.rev), Some(4));
        let forming = CnaBar {
            is_final: false,
            rev: 1,
            ..stored.clone()
        };
        assert_eq!(
            revise(Some(&forming), fresh("10.05", true)),
            (
                Applied::Changed,
                Some(CnaBar {
                    is_final: true,
                    rev: 2,
                    ..stored.clone()
                })
            )
        );
        assert_eq!(
            revise(Some(&forming), fresh("10.07", false))
                .1
                .map(|b| (b.rev, b.is_final, b.close)),
            Some((2, false, "10.07".to_string()))
        );
    }

    #[test]
    fn history_states() {
        let names: Vec<&str> = [
            History::Off,
            History::Unchecked,
            History::Due(5),
            History::Running,
            History::Done,
        ]
        .iter()
        .map(|h| h.as_str())
        .collect();
        assert_eq!(names, ["off", "unchecked", "due", "running", "done"]);
        let pending: Vec<bool> = [
            History::Off,
            History::Unchecked,
            History::Due(5),
            History::Running,
            History::Done,
        ]
        .iter()
        .map(|h| h.pending())
        .collect();
        assert_eq!(pending, [false, true, true, true, false]);
        assert_eq!(SymbolState::new(Exchange::Sse, 2).history.state, History::Off);
    }

    #[test]
    fn restored_bars_keep_their_revisions() {
        let mut b = BarBook::default();
        let stored = CnaBar {
            bar_end_us: T,
            open: "10.00".into(),
            high: "10.20".into(),
            low: "9.90".into(),
            close: "10.05".into(),
            volume: 100,
            is_final: true,
            rev: 3,
        };
        assert!(b.restore(stored.clone(), 20261102, Some(0)));
        assert!(
            !b.restore(
                CnaBar {
                    rev: 2,
                    ..stored.clone()
                },
                20261102,
                Some(0)
            ),
            "an older revision is not kept"
        );
        assert_eq!(b.oldest_end(), Some(T));
        // The same content fetched again is not a change; a correction continues from rev 3.
        assert_eq!(b.apply(n(T, "10.05", 100, true, 20261102), 0).0, Applied::Same);
        let (a, bar) = b.apply(n(T, "10.06", 100, true, 20261102), 0);
        assert_eq!((a, bar.map(|x| x.rev)), (Applied::Revised, Some(4)));
    }

    #[test]
    fn ranges_days_and_capacity() {
        let mut b = BarBook::default();
        let p = 300_000_000;
        b.apply(n(T - 2 * p, "9.00", 1, true, 20261030), 0);
        for i in 0..3 {
            b.apply(n(T + i * p, "10.00", 1, i < 2, 20261102), 0);
        }
        let (bars, more) = b.after(T - 2 * p, 2);
        assert_eq!((bars.len(), more, bars[0].bar.bar_end_us), (2, true, T));
        let (bars, more) = b.after(T, 10);
        assert_eq!((bars.len(), more), (2, false));
        assert_eq!(b.of_day(20261102).len(), 3);
        assert_eq!(
            b.newest_before_day(20261102).map(|x| x.bar.close.as_str()),
            Some("9.00")
        );
        assert_eq!(b.newest_final_end(), Some(T + p));
        assert!(b.is_final_at(T + p) && !b.is_final_at(T + 2 * p) && !b.is_final_at(T + 3 * p));
        assert_eq!(b.newest().map(|x| x.bar.bar_end_us), Some(T + 2 * p));
        b.keep_from(20261102);
        assert_eq!(b.len(), 3);
        for i in 0..200 {
            b.apply(n(T + (10 + i) * p, "10.00", 1, true, 20261102), 0);
        }
        assert_eq!(b.len(), MAX_BARS);
        assert!(!b.is_empty());
        assert_eq!(b.all().count(), MAX_BARS);
    }
}
