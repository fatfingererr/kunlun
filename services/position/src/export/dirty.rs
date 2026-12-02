//! Nodes whose figures changed since they were last sent, and when each may be sent again.
//!
//! The engine marks changes at the single place each kind of state changes:
//!
//! | Change | Marked |
//! |---|---|
//! | a fill or an order event of a track | the track ("fill-dirty"): its symbol node, its order and carry rows, its account, fund, and total nodes; and its symbol's mark |
//! | a mark moved (trade price, manual marks, quote), or a corrected close of a kept day (it moves the drawdown windows of the symbol's tracks and of their accounts, funds, and the total) | the symbol, at every level ("price-dirty"): every node holding the symbol |
//! | cash allocated to or recalled from an account | the nodes whose drawdown denominator moved: the account's symbol and account nodes in the currency, its fund's and the total's |
//! | the drawdown backfill of a market | every track of the market, as for a fill: its symbol node, its order and carry rows, its account, fund, and total nodes |
//! | a rollover, opening lots, a reconnect, the start | everything (full resend of the current trading days) |
//!
//! [`DirtySet::due`] decides what goes out now: fill-dirty tracks, the nodes of cash changes, and
//! moved marks every `pnl_flush_ms`; price-dirty symbols per level once that level's `mark_refresh_ms` has passed
//! since it was last sent. The intervals are measured on a monotonic clock, so a step of the wall
//! clock never delays or bunches the flushes. A node is sent at most once per flush with its latest figures,
//! however often it changed in between, so the set never holds more than the nodes there are.

use std::collections::BTreeSet;

use kunlun_common::account_id::FullAccount;
use kunlun_common::market::Market;
use kunlun_common::position::{Ccy, FundId, PnlLevel, PositionKey, SymbolKey};

use crate::config::MarkRefreshConfig;
use crate::engine::book::Ledger;

/// One node, or the order level of one track.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Node {
    /// Total of a market and currency.
    Total(Market, Ccy),
    /// Fund of a market and currency.
    Fund(FundId, Market, Ccy),
    /// Account of a market and currency.
    Account(FullAccount, Market, Ccy),
    /// Symbol node of a track.
    Symbol(PositionKey),
    /// Carry row and order rows of a track.
    Orders(PositionKey),
}

/// Intervals of [`DirtySet::due`] in microseconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Throttle {
    /// Fill-dirty tracks and moved marks.
    pub fill_us: i64,
    /// Price-dirty symbols, per level (indexed by [`PnlLevel::as_u8`]).
    pub price_us: [i64; 5],
}

impl Throttle {
    /// Intervals of `pnl_flush_ms` and `mark_refresh_ms`.
    pub fn new(pnl_flush_ms: u64, refresh: &MarkRefreshConfig) -> Self {
        let us = |ms: u64| i64::try_from(ms.saturating_mul(1_000)).unwrap_or(i64::MAX);
        Self {
            fill_us: us(pnl_flush_ms),
            price_us: PnlLevel::ALL.map(|l| us(refresh.of(l))),
        }
    }
}

/// What is due now.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Due {
    /// Send every node and every mark of the current trading days.
    pub everything: bool,
    /// Tracks changed by fills or order events.
    pub tracks: BTreeSet<PositionKey>,
    /// Nodes changed by cash allocations.
    pub cash_nodes: BTreeSet<Node>,
    /// Symbols whose mark moved, per level whose interval has passed (indexed by level).
    pub prices: [Option<BTreeSet<SymbolKey>>; 5],
    /// Symbols whose mark record may have changed.
    pub marks: BTreeSet<SymbolKey>,
}

impl Due {
    /// Whether nothing is due.
    pub fn is_empty(&self) -> bool {
        !self.everything
            && self.tracks.is_empty()
            && self.cash_nodes.is_empty()
            && self.prices.iter().all(Option::is_none)
            && self.marks.is_empty()
    }

    /// The nodes behind the due tracks, cash changes, and prices.
    pub fn nodes(&self, ledger: &Ledger) -> BTreeSet<Node> {
        let mut out = self.cash_nodes.clone();
        for k in &self.tracks {
            out.insert(Node::Symbol(k.clone()));
            out.insert(Node::Orders(k.clone()));
            if let Some(c) = ledger.ccy_of(&k.sym) {
                out.insert(Node::Account(k.account, k.market(), c));
                out.insert(Node::Fund(k.account.fund, k.market(), c));
                out.insert(Node::Total(k.market(), c));
            }
        }
        if self.prices.iter().all(Option::is_none) {
            return out;
        }
        let level = |l: PnlLevel| self.prices[l.as_u8() as usize].as_ref();
        if let Some(syms) = level(PnlLevel::Total) {
            for s in syms {
                if let Some(c) = ledger.ccy_of(s) {
                    out.insert(Node::Total(s.market, c));
                }
            }
        }
        let below = [PnlLevel::Fund, PnlLevel::Account, PnlLevel::Symbol, PnlLevel::Order];
        if below.iter().all(|l| level(*l).is_none()) {
            return out;
        }
        for (k, c, _) in ledger.books() {
            let held = |l: PnlLevel| level(l).is_some_and(|syms| syms.contains(&k.sym));
            if held(PnlLevel::Fund) {
                out.insert(Node::Fund(k.account.fund, k.market(), c));
            }
            if held(PnlLevel::Account) {
                out.insert(Node::Account(k.account, k.market(), c));
            }
            if held(PnlLevel::Symbol) {
                out.insert(Node::Symbol(k.clone()));
            }
            if held(PnlLevel::Order) {
                out.insert(Node::Orders(k));
            }
        }
        out
    }
}

/// Changes not sent yet.
#[derive(Clone, Debug, Default)]
pub struct DirtySet {
    everything: bool,
    tracks: BTreeSet<PositionKey>,
    cash_nodes: BTreeSet<Node>,
    prices: [BTreeSet<SymbolKey>; 5],
    marks: BTreeSet<SymbolKey>,
    last_fill_us: Option<i64>,
    last_price_us: [Option<i64>; 5],
}

impl DirtySet {
    /// A fill or an order event changed `key`.
    pub fn on_track(&mut self, key: &PositionKey) {
        self.tracks.insert(key.clone());
    }

    /// Cash was allocated to or recalled from `account` in `ccy`: the drawdown denominator of
    /// its symbol and account nodes in `ccy`, of its fund's, and of the total's moved, in every
    /// market `ledger` has tracks of `ccy` in.
    pub fn on_cash(&mut self, ledger: &Ledger, account: &FullAccount, ccy: Ccy) {
        for (k, c, _) in ledger.books().filter(|(_, c, _)| *c == ccy) {
            let m = k.market();
            if k.account.fund == account.fund {
                self.cash_nodes.insert(Node::Fund(account.fund, m, c));
            }
            self.cash_nodes.insert(Node::Total(m, c));
            if k.account == *account {
                self.cash_nodes.insert(Node::Account(*account, m, c));
                self.cash_nodes.insert(Node::Symbol(k));
            }
        }
    }

    /// The drawdown of `market` was backfilled: every track of the market in `ledger` changed.
    pub fn on_market(&mut self, ledger: &Ledger, market: Market) {
        self.tracks.extend(
            ledger
                .books()
                .filter(|(k, _, _)| k.market() == market)
                .map(|(k, _, _)| k),
        );
    }

    /// The mark of `sym` may have moved.
    pub fn on_mark(&mut self, sym: &SymbolKey) {
        for set in &mut self.prices {
            set.insert(sym.clone());
        }
        self.marks.insert(sym.clone());
    }

    /// Everything is to be sent again.
    pub fn on_everything(&mut self) {
        self.everything = true;
    }

    /// Whether a full resend is pending.
    pub fn everything_pending(&self) -> bool {
        self.everything
    }

    /// Number of tracks, nodes, symbols, and marks waiting.
    pub fn len(&self) -> usize {
        self.tracks.len()
            + self.cash_nodes.len()
            + self.prices.iter().map(BTreeSet::len).sum::<usize>()
            + self.marks.len()
    }

    /// Whether nothing waits.
    pub fn is_empty(&self) -> bool {
        !self.everything && self.len() == 0
    }

    /// Take what is due at `now_us` (see the module documentation); what is not due stays.
    pub fn due(&mut self, now_us: i64, t: &Throttle) -> Due {
        let passed = |last: Option<i64>, every: i64| last.is_none_or(|l| now_us.saturating_sub(l) >= every);
        if self.everything {
            let due = Due {
                everything: true,
                ..Due::default()
            };
            *self = DirtySet {
                last_fill_us: Some(now_us),
                last_price_us: [Some(now_us); 5],
                ..DirtySet::default()
            };
            return due;
        }
        let mut due = Due::default();
        if (!self.tracks.is_empty() || !self.cash_nodes.is_empty() || !self.marks.is_empty())
            && passed(self.last_fill_us, t.fill_us)
        {
            due.tracks = std::mem::take(&mut self.tracks);
            due.cash_nodes = std::mem::take(&mut self.cash_nodes);
            due.marks = std::mem::take(&mut self.marks);
            self.last_fill_us = Some(now_us);
        }
        for (i, set) in self.prices.iter_mut().enumerate() {
            if !set.is_empty() && passed(self.last_price_us[i], t.price_us[i]) {
                due.prices[i] = Some(std::mem::take(set));
                self.last_price_us[i] = Some(now_us);
            }
        }
        due
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(acct: &str, sym: &str) -> PositionKey {
        PositionKey::new(
            acct.parse().unwrap(),
            SymbolKey::new(Market::CnA, sym),
            kunlun_common::position::TradeClass::Cash,
        )
    }

    fn throttle() -> Throttle {
        Throttle::new(1_000, &MarkRefreshConfig::default())
    }

    const S: i64 = 1_000_000;

    #[test]
    fn marks_are_throttled_per_level() {
        let t = throttle();
        let mut d = DirtySet::default();
        let sym = SymbolKey::new(Market::CnA, "600519");
        d.on_mark(&sym);
        // The first change after a quiet period goes out at once at every level.
        let due = d.due(10 * S, &t);
        assert!(due.prices.iter().all(Option::is_some));
        assert_eq!(due.marks, BTreeSet::from([sym.clone()]));
        assert!(d.is_empty());

        // Changes 1.5 s later: total, fund, and account (1 s) are due; symbol (5 s) and order
        // (60 s) wait.
        d.on_mark(&sym);
        let due = d.due(10 * S + 1_500_000, &t);
        let due_levels: Vec<bool> = due.prices.iter().map(Option::is_some).collect();
        assert_eq!(due_levels, [true, true, true, false, false]);
        assert!(!d.is_empty(), "symbol and order levels still wait");
        // 5 s after the first send the symbol level is due, the order level still waits.
        let due = d.due(15 * S, &t);
        let due_levels: Vec<bool> = due.prices.iter().map(Option::is_some).collect();
        assert_eq!(due_levels, [false, false, false, true, false]);
        let due = d.due(70 * S, &t);
        let due_levels: Vec<bool> = due.prices.iter().map(Option::is_some).collect();
        assert_eq!(due_levels, [false, false, false, false, true]);
        assert!(d.is_empty());
    }

    #[test]
    fn fills_are_flushed_at_their_own_interval_and_merged() {
        let t = throttle();
        let mut d = DirtySet::default();
        let k = key("A0010000001", "600519");
        d.on_track(&k);
        assert_eq!(d.due(S, &t).tracks.len(), 1);
        // Ten fills of one track within the interval are one node when it is due.
        for _ in 0..10 {
            d.on_track(&k);
        }
        d.on_track(&key("A0010000002", "600519"));
        assert!(d.due(S + 500_000, &t).tracks.is_empty(), "within pnl_flush_ms");
        let due = d.due(2 * S, &t);
        assert_eq!(due.tracks.len(), 2);
        assert!(d.due(10 * S, &t).is_empty());
    }

    #[test]
    fn cash_changes_make_the_nodes_of_their_denominators_due() {
        use crate::engine::book::LedgerSettings;
        use kunlun_common::order_types::Side;
        use kunlun_common::position::{Amount, ChargeSource, Charges, TradeClass};

        let mut ledger = Ledger::new(LedgerSettings::default());
        for (seq, account, symbol) in [
            (1, "A0010000001", "600519"),
            (2, "A0010000002", "600519"),
            (3, "B0020000003", "000001"),
        ] {
            let px: kunlun_common::market::Price = "10.00".parse().unwrap();
            let fill = crate::engine::Fill {
                exec_id: std::sync::Arc::from(format!("A20261030{seq:010}")),
                exec_seq: seq,
                trading_day: 20261030,
                order_id: seq,
                key: PositionKey::new(
                    account.parse().unwrap(),
                    SymbolKey::new(Market::CnA, symbol),
                    TradeClass::Cash,
                ),
                ccy: Ccy::CNY,
                side: Side::Buy,
                qty: 100,
                amount: Amount::of(&px, 100).unwrap(),
                px,
                ch: Charges::new(Amount::ZERO, Amount::ZERO),
                ch_source: ChargeSource::Config,
                transact_time_us: 0,
                cum_qty: 100,
                order_qty: 100,
                source: crate::engine::FillSource::Live,
            };
            ledger.apply_fill(&fill).unwrap();
        }
        let t = throttle();
        let mut d = DirtySet::default();
        let a1: FullAccount = "A0010000001".parse().unwrap();
        d.on_cash(&ledger, &a1, Ccy::USD);
        assert!(d.is_empty(), "no track in the currency");
        d.on_cash(&ledger, &a1, Ccy::CNY);
        assert_eq!(d.len(), 4);
        let due = d.due(S, &t);
        let want = BTreeSet::from([
            Node::Total(Market::CnA, Ccy::CNY),
            Node::Fund(*b"A001", Market::CnA, Ccy::CNY),
            Node::Account(a1, Market::CnA, Ccy::CNY),
            Node::Symbol(key("A0010000001", "600519")),
        ]);
        assert_eq!(due.nodes(&ledger), want);
        assert!(d.is_empty());
        // Within pnl_flush_ms they wait, like the fills.
        d.on_cash(&ledger, &a1, Ccy::CNY);
        assert!(d.due(S + 500_000, &t).is_empty());
        assert_eq!(d.due(2 * S, &t).cash_nodes, want);

        // A backfilled market: every track of it, with its nodes; another market adds nothing.
        d.on_market(&ledger, Market::Fx);
        assert!(d.is_empty());
        d.on_market(&ledger, Market::CnA);
        let due = d.due(10 * S, &t);
        assert_eq!(due.tracks.len(), 3);
        let nodes = due.nodes(&ledger);
        assert!(nodes.contains(&Node::Account("B0020000003".parse().unwrap(), Market::CnA, Ccy::CNY)));
        assert!(nodes.contains(&Node::Fund(*b"B002", Market::CnA, Ccy::CNY)));
        assert!(nodes.contains(&Node::Total(Market::CnA, Ccy::CNY)));
        assert_eq!(
            nodes.len(),
            3 * 2 + 3 + 2 + 1,
            "symbol and order rows of three tracks, three accounts, two funds, the total"
        );
    }

    #[test]
    fn everything_replaces_the_rest_and_restarts_the_intervals() {
        let t = throttle();
        let mut d = DirtySet::default();
        d.on_track(&key("A0010000001", "600519"));
        d.on_mark(&SymbolKey::new(Market::CnA, "600519"));
        d.on_everything();
        assert!(d.everything_pending());
        let due = d.due(S, &t);
        assert!(due.everything && due.tracks.is_empty());
        assert!(d.is_empty());
        // The intervals start again from the full send.
        d.on_mark(&SymbolKey::new(Market::CnA, "600519"));
        assert!(d.due(S + 100_000, &t).prices.iter().all(Option::is_none));
    }
}
