//! The poll list: the one place that decides whose quotes are fetched.
//!
//! | Source | Symbols | Updated |
//! |---|---|---|
//! | `held` | any account holds a position in it, in any trade class | every fill and opening-lot import |
//! | `traded` | traded on its market's current trading day; once nobody holds it, it leaves `[quote] poll_linger_ms` after its last fill (0: at the rollover) | every fill, the linger timer, the market's rollover |
//! | `watchlist` | listed in the watchlist file | the file is reloaded when its modification time changes |
//! | `instruments` | every enabled instrument of `[position] instruments`, with `[quote] include_instruments` | at startup |
//!
//! The engine owns the [`PollTracker`] and updates it at the state changes above; whenever the
//! set of symbols changes it publishes a new [`PollList`] through a `watch` channel, from which
//! the poller takes the latest list at every poll. The list is kept, and shown by the
//! administration interface, whether or not quotes are polled.
//!
//! Watchlist file, one list of symbols per market (`fx`, `cna`); a missing file lists nothing:
//!
//! ```toml
//! fx = ["EURUSD", "USDJPY"]
//! cna = ["600519", "000001"]
//! ```

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use kunlun_common::market::Market;
use kunlun_common::position::SymbolKey;
use kunlun_common::quote::QuoteSymbol;
use tokio::sync::watch;
use tracing::debug;

use crate::engine::book::Ledger;

/// One symbol of the poll list and why it is there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PollEntry {
    /// Symbol.
    pub sym: SymbolKey,
    /// An account holds it.
    pub held: bool,
    /// Traded on the current trading day (within the linger time when nobody holds it).
    pub traded: bool,
    /// Listed in the watchlist file.
    pub watchlist: bool,
    /// An enabled instrument polled with `include_instruments`.
    pub instrument: bool,
}

impl PollEntry {
    /// Names of the sources that put the symbol on the list.
    pub fn sources(&self) -> Vec<&'static str> {
        [
            (self.held, "held"),
            (self.traded, "traded"),
            (self.watchlist, "watchlist"),
            (self.instrument, "instruments"),
        ]
        .into_iter()
        .filter_map(|(on, name)| on.then_some(name))
        .collect()
    }
}

/// The symbols to poll, ordered by market and symbol.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PollList {
    /// Entries.
    pub entries: Vec<PollEntry>,
}

impl PollList {
    /// The symbols in request form.
    pub fn symbols(&self) -> Vec<QuoteSymbol> {
        self.entries.iter().map(|e| QuoteSymbol::of(&e.sym)).collect()
    }

    /// Number of symbols.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the list is empty.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Whether `sym` is on the list.
    pub fn contains(&self, sym: &SymbolKey) -> bool {
        self.entries.binary_search_by(|e| e.sym.cmp(sym)).is_ok()
    }
}

/// `[quote]` settings of the poll list.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PollSettings {
    /// Watchlist file; `None` lists nothing.
    pub watchlist: Option<PathBuf>,
    /// Whether every enabled instrument is polled.
    pub include_instruments: bool,
    /// How long (milliseconds) a symbol nobody holds stays after its last fill; 0 until the
    /// rollover.
    pub linger_ms: u64,
}

/// Outcome of a watchlist check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WatchlistReload {
    /// The file did not change.
    Unchanged,
    /// The file was (re)loaded, or removed, with this many symbols.
    Loaded(usize),
    /// The file is invalid; the previous list stays.
    Invalid(String),
}

/// Symbols of a watchlist file; a missing file lists nothing.
pub fn load_watchlist(path: &Path) -> Result<BTreeSet<SymbolKey>, String> {
    let text = match kunlun_common::config::read_config_file(path) {
        Ok(t) => t,
        Err(kunlun_common::config::ConfigError::Io { source, .. }) if source.kind() == std::io::ErrorKind::NotFound => {
            return Ok(BTreeSet::new());
        }
        Err(e) => {
            return Err(e.to_string());
        }
    };
    let file: BTreeMap<String, Vec<String>> =
        kunlun_common::config::parse_toml(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut out = BTreeSet::new();
    for (key, symbols) in file {
        let market = Market::parse(&key)
            .filter(|m| m.as_str() == key)
            .ok_or_else(|| format!("{}: {key:?} is not a market (fx / cna)", path.display()))?;
        for s in symbols {
            let q = QuoteSymbol {
                market: market.as_u8(),
                symbol: s.clone(),
            };
            q.validate()
                .map_err(|e| format!("{}: {key} symbol {s:?}: {e}", path.display()))?;
            out.insert(SymbolKey::new(market, &s));
        }
    }
    Ok(out)
}

/// The engine's side of the poll list.
pub struct PollTracker {
    settings: PollSettings,
    /// Tracks with a non-zero position, per symbol.
    open: BTreeMap<SymbolKey, u32>,
    /// Last fill of the current trading day, per symbol (engine time).
    traded: BTreeMap<SymbolKey, i64>,
    watchlist: BTreeSet<SymbolKey>,
    /// Modification time of the watchlist file last loaded (`Some(None)`: no file).
    watch_mtime: Option<Option<SystemTime>>,
    instruments: BTreeSet<SymbolKey>,
    /// Symbols the last answer reported unknown.
    unknown: BTreeSet<SymbolKey>,
    current: Arc<PollList>,
    tx: watch::Sender<Arc<PollList>>,
}

impl PollTracker {
    /// Tracker of `settings`; `instruments` are the enabled instruments (used with
    /// `include_instruments`).
    pub fn new(settings: PollSettings, instruments: &BTreeSet<SymbolKey>) -> Self {
        let current = Arc::new(PollList::default());
        let (tx, _) = watch::channel(current.clone());
        let instruments = if settings.include_instruments {
            instruments.clone()
        } else {
            BTreeSet::new()
        };
        let mut t = Self {
            settings,
            open: BTreeMap::new(),
            traded: BTreeMap::new(),
            watchlist: BTreeSet::new(),
            watch_mtime: None,
            instruments,
            unknown: BTreeSet::new(),
            current,
            tx,
        };
        t.publish();
        t
    }

    /// Receiver of every list published from now on (starting with the current one).
    pub fn subscribe(&self) -> watch::Receiver<Arc<PollList>> {
        self.tx.subscribe()
    }

    /// The current list.
    pub fn current(&self) -> &Arc<PollList> {
        &self.current
    }

    /// Settings.
    pub fn settings(&self) -> &PollSettings {
        &self.settings
    }

    /// Recount the held symbols from `ledger`; returns whether the list changed.
    pub fn rebuild_open(&mut self, ledger: &Ledger) -> bool {
        let mut open: BTreeMap<SymbolKey, u32> = BTreeMap::new();
        for (k, _, book) in ledger.books() {
            if book.qty() != 0 {
                *open.entry(k.sym).or_default() += 1;
            }
        }
        self.open = open;
        self.publish()
    }

    /// Record, at `now_us`, the symbols of `ledger` traded on their current day that have no
    /// fill time yet (after recovery); returns whether the list changed.
    pub fn seed_traded(&mut self, ledger: &Ledger, now_us: i64) -> bool {
        for (k, _, book) in ledger.books() {
            if book.fills > 0 {
                self.traded.entry(k.sym).or_insert(now_us);
            }
        }
        self.publish()
    }

    /// A fill of `sym` at `now_us` took its track from `was_open` to `is_open` (non-zero
    /// position); returns whether the list changed.
    pub fn on_fill(&mut self, sym: &SymbolKey, was_open: bool, is_open: bool, now_us: i64) -> bool {
        match (was_open, is_open) {
            (false, true) => *self.open.entry(sym.clone()).or_default() += 1,
            (true, false) => {
                if let Some(n) = self.open.get_mut(sym) {
                    *n = n.saturating_sub(1);
                    if *n == 0 {
                        self.open.remove(sym);
                    }
                }
            }
            _ => {}
        }
        self.traded.insert(sym.clone(), now_us);
        self.publish()
    }

    /// `market` started its next trading day: its symbols traded on the day before leave
    /// unless held; returns whether the list changed.
    pub fn on_rollover(&mut self, market: Market) -> bool {
        self.traded.retain(|k, _| k.market != market);
        self.publish()
    }

    /// Drop the traded symbols whose last fill is older than the linger time at `now_us`;
    /// returns whether the list changed.
    pub fn expire(&mut self, now_us: i64) -> bool {
        if self.settings.linger_ms == 0 {
            return false;
        }
        let linger = i64::try_from(self.settings.linger_ms.saturating_mul(1_000)).unwrap_or(i64::MAX);
        let before = self.traded.len();
        self.traded.retain(|_, t| now_us.saturating_sub(*t) < linger);
        before != self.traded.len() && self.publish()
    }

    /// Load the watchlist file when its modification time changed since the last load.
    pub fn reload_watchlist(&mut self) -> WatchlistReload {
        let Some(path) = self.settings.watchlist.clone() else {
            return WatchlistReload::Unchanged;
        };
        let mtime = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        if self.watch_mtime == Some(mtime) {
            return WatchlistReload::Unchanged;
        }
        self.watch_mtime = Some(mtime);
        match load_watchlist(&path) {
            Ok(list) => {
                let n = list.len();
                self.watchlist = list;
                self.publish();
                WatchlistReload::Loaded(n)
            }
            Err(e) => WatchlistReload::Invalid(e),
        }
    }

    /// Record whether the last answer reported `sym` unknown.
    pub fn set_unknown(&mut self, sym: &SymbolKey, unknown: bool) {
        if unknown {
            self.unknown.insert(sym.clone());
        } else {
            self.unknown.remove(sym);
        }
    }

    /// Whether the last answer reported `sym` unknown.
    pub fn is_unknown(&self, sym: &SymbolKey) -> bool {
        self.unknown.contains(sym)
    }

    fn build(&self) -> PollList {
        let mut syms: BTreeSet<&SymbolKey> = BTreeSet::new();
        syms.extend(self.open.keys());
        syms.extend(self.traded.keys());
        syms.extend(self.watchlist.iter());
        syms.extend(self.instruments.iter());
        PollList {
            entries: syms
                .into_iter()
                .map(|s| PollEntry {
                    sym: s.clone(),
                    held: self.open.contains_key(s),
                    traded: self.traded.contains_key(s),
                    watchlist: self.watchlist.contains(s),
                    instrument: self.instruments.contains(s),
                })
                .collect(),
        }
    }

    /// Publish the list when it differs from the current one; returns whether it did.
    fn publish(&mut self) -> bool {
        let list = self.build();
        if list == *self.current {
            return false;
        }
        let symbols_changed = list.len() != self.current.len()
            || list
                .entries
                .iter()
                .zip(self.current.entries.iter())
                .any(|(a, b)| a.sym != b.sym);
        self.current = Arc::new(list);
        self.unknown.retain(|s| self.current.contains(s));
        self.tx.send_replace(self.current.clone());
        if symbols_changed {
            debug!("position.quote: poll.list n={}", self.current.len());
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::book::LedgerSettings;
    use crate::engine::{Fill, FillSource};
    use kunlun_common::market::Price;
    use kunlun_common::order_types::Side;
    use kunlun_common::position::{Amount, Ccy, ChargeSource, Charges, PositionKey, TradeClass};

    fn sym(m: Market, s: &str) -> SymbolKey {
        SymbolKey::new(m, s)
    }

    fn syms(t: &PollTracker) -> Vec<String> {
        t.current()
            .entries
            .iter()
            .map(|e| format!("{}:{}:{}", e.sym.market, e.sym.symbol, e.sources().join("+")))
            .collect()
    }

    #[test]
    fn dynamic_symbols_follow_positions_and_the_trading_day() {
        let mut t = PollTracker::new(PollSettings::default(), &BTreeSet::new());
        let mut rx = t.subscribe();
        assert!(t.current().is_empty());
        let a = sym(Market::CnA, "600519");
        let f = sym(Market::Fx, "EURUSD");
        // Opening a position puts the symbol on the list and publishes it.
        assert!(t.on_fill(&a, false, true, 10));
        assert!(rx.has_changed().unwrap());
        assert_eq!(rx.borrow_and_update().len(), 1);
        // A second account opening the same symbol changes nothing published.
        assert!(!t.on_fill(&a, false, true, 11));
        assert!(!rx.has_changed().unwrap());
        assert!(t.on_fill(&f, false, true, 12));
        assert_eq!(syms(&t), ["fx:EURUSD:held+traded", "cna:600519:held+traded"]);
        // Both accounts close: still traded today, so it stays until the rollover.
        assert!(!t.on_fill(&a, true, false, 13));
        assert!(t.on_fill(&a, true, false, 14), "no longer held");
        assert_eq!(syms(&t), ["fx:EURUSD:held+traded", "cna:600519:traded"]);
        assert!(
            !t.expire(i64::MAX),
            "without a linger time a traded symbol stays all day"
        );
        assert!(t.on_rollover(Market::CnA));
        assert_eq!(syms(&t), ["fx:EURUSD:held+traded"]);
        // A held symbol stays across its rollover.
        assert!(t.on_rollover(Market::Fx));
        assert_eq!(syms(&t), ["fx:EURUSD:held"]);
        assert!(t.current().contains(&f) && !t.current().contains(&a));
        assert_eq!(
            t.current().symbols(),
            vec![QuoteSymbol {
                market: 1,
                symbol: "EURUSD".into()
            }]
        );
    }

    #[test]
    fn flat_symbols_leave_after_the_linger_time() {
        let mut t = PollTracker::new(
            PollSettings {
                linger_ms: 1_000,
                ..PollSettings::default()
            },
            &BTreeSet::new(),
        );
        let a = sym(Market::CnA, "600519");
        let b = sym(Market::CnA, "000001");
        t.on_fill(&a, false, true, 0);
        t.on_fill(&a, true, false, 500_000);
        t.on_fill(&b, false, true, 600_000);
        assert!(!t.expire(1_499_999));
        assert!(t.expire(1_500_000), "a: flat, last fill 1 s ago");
        assert_eq!(syms(&t), ["cna:000001:held+traded"]);
        assert!(t.expire(10_000_000));
        assert_eq!(syms(&t), ["cna:000001:held"], "b is held: it stays");
        assert!(!t.expire(20_000_000));
    }

    #[test]
    fn watchlist_and_instruments_are_merged() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("quote_watchlist.toml");
        let instruments = BTreeSet::from([sym(Market::Fx, "USDJPY"), sym(Market::CnA, "600519")]);
        let settings = PollSettings {
            watchlist: Some(path.clone()),
            include_instruments: true,
            linger_ms: 0,
        };
        let mut t = PollTracker::new(settings, &instruments);
        assert_eq!(syms(&t), ["fx:USDJPY:instruments", "cna:600519:instruments"]);
        // A missing file lists nothing.
        assert_eq!(t.reload_watchlist(), WatchlistReload::Loaded(0));
        assert_eq!(t.reload_watchlist(), WatchlistReload::Unchanged);
        std::fs::write(&path, "fx = [\"EURUSD\"]\ncna = [\"600519\", \"000001\"]\n").unwrap();
        assert_eq!(t.reload_watchlist(), WatchlistReload::Loaded(3));
        assert_eq!(
            syms(&t),
            [
                "fx:EURUSD:watchlist",
                "fx:USDJPY:instruments",
                "cna:000001:watchlist",
                "cna:600519:watchlist+instruments"
            ]
        );
        assert_eq!(
            t.reload_watchlist(),
            WatchlistReload::Unchanged,
            "same modification time"
        );
        // An invalid file keeps the previous list.
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(&path, "nyse = [\"IBM\"]\n").unwrap();
        assert!(matches!(t.reload_watchlist(), WatchlistReload::Invalid(e) if e.contains("not a market")));
        assert_eq!(t.current().len(), 4);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(t.reload_watchlist(), WatchlistReload::Loaded(0));
        assert_eq!(syms(&t), ["fx:USDJPY:instruments", "cna:600519:instruments"]);
        // Without include_instruments the instruments are ignored.
        let mut t = PollTracker::new(PollSettings::default(), &instruments);
        assert!(t.current().is_empty());
        assert_eq!(t.reload_watchlist(), WatchlistReload::Unchanged, "no watchlist file");
    }

    #[test]
    fn watchlist_file_rules() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("w.toml");
        for (text, needle) in [
            ("FX = [\"EURUSD\"]\n", "not a market"),
            ("fx = [\"\"]\n", "must not be empty"),
            ("fx = [\"EUR USD\"]\n", "space"),
            ("fx = \"EURUSD\"\n", "w.toml"),
        ] {
            std::fs::write(&p, text).unwrap();
            let err = load_watchlist(&p).unwrap_err();
            assert!(err.contains(needle), "{text}: {err}");
        }
        std::fs::write(&p, "# nothing\n").unwrap();
        assert!(load_watchlist(&p).unwrap().is_empty());
    }

    #[test]
    fn rebuild_counts_open_tracks_and_seeds_the_traded_symbols() {
        let mut ledger = Ledger::new(LedgerSettings::default());
        let fill = |acct: &str, seq: u64, side: Side, qty: i64| {
            let px: Price = "100.00".parse().unwrap();
            Fill {
                exec_id: Arc::from(format!("A20261030{seq:010}")),
                exec_seq: seq,
                trading_day: 20261030,
                order_id: seq,
                key: PositionKey::new(
                    acct.parse().unwrap(),
                    SymbolKey::new(Market::CnA, "600519"),
                    TradeClass::Cash,
                ),
                ccy: Ccy::CNY,
                side,
                qty,
                px,
                amount: Amount::of(&px, qty).unwrap(),
                ch: Charges::default(),
                ch_source: ChargeSource::Config,
                transact_time_us: 1,
                cum_qty: qty as u64,
                order_qty: qty as u64,
                source: FillSource::Live,
            }
        };
        ledger.apply_fill(&fill("A0010000001", 1, Side::Buy, 100)).unwrap();
        ledger.apply_fill(&fill("A0010000002", 2, Side::Buy, 100)).unwrap();
        ledger.apply_fill(&fill("A0010000002", 3, Side::Sell, 100)).unwrap();
        let mut t = PollTracker::new(
            PollSettings {
                linger_ms: 1_000,
                ..PollSettings::default()
            },
            &BTreeSet::new(),
        );
        assert!(t.rebuild_open(&ledger));
        assert_eq!(syms(&t), ["cna:600519:held"]);
        assert!(t.seed_traded(&ledger, 5_000_000));
        assert_eq!(syms(&t), ["cna:600519:held+traded"]);
        // One open track: closing it leaves the symbol traded only.
        assert!(t.on_fill(&SymbolKey::new(Market::CnA, "600519"), true, false, 5_500_000));
        assert_eq!(syms(&t), ["cna:600519:traded"]);
        assert!(t.expire(6_500_000));
        assert!(t.current().is_empty());
        // Unknown flags are dropped with the symbol.
        t.on_fill(&SymbolKey::new(Market::CnA, "600519"), false, true, 7_000_000);
        t.set_unknown(&SymbolKey::new(Market::CnA, "600519"), true);
        assert!(t.is_unknown(&SymbolKey::new(Market::CnA, "600519")));
        t.on_fill(&SymbolKey::new(Market::CnA, "600519"), true, false, 7_000_000);
        t.expire(9_000_000);
        assert!(!t.is_unknown(&SymbolKey::new(Market::CnA, "600519")));
    }
}
