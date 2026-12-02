//! The market-data subscriptions of the connection, shared by the order form, the target dialog,
//! the positions and plan tabs and the tasks tab.
//!
//! The SDK keeps one desired set of symbols per connection, sends it again after every reconnect
//! and passes on only the values of symbols in it, so a symbol stays subscribed while anything in
//! the window wants it. [`MarketSubs`] is that set as the window wants it:
//!
//! - the order form's A-share symbol (once it settled), always first;
//! - the symbol of the open target dialog, which the dialog prices its preview with;
//! - the positions and plan tabs' symbols in their priority order ([`position_candidates`]):
//!   A-shares with a quantity, an active target or a row of the risk plan, those with a target
//!   first, then by absolute market value, then by symbol;
//! - the A-share symbols of the tasks in progress, which their live figures are priced with
//!   ([`super::tasks::TaskState::symbols`]), last;
//!
//! cut at the connection's limit ([`MARKET_SUB_LIMIT`] by default, the gateway's default limit).
//! [`MarketSubs::plan`] compares that with what was sent and returns one subscribe and one
//! unsubscribe request, each within [`MAX_MARKET_ITEMS`]; the unsubscribe goes out first, so the
//! gateway never holds more symbols than the limit in between. Switching the form's symbol thus
//! leaves a position's symbol subscribed, a position closed without a target is unsubscribed at
//! the next plan (its last price stays in [`super::positions::LivePrices`]), and closing the target
//! dialog releases its symbol unless the form or a position keeps it. A task's symbol never takes
//! the place of one the form, the dialog or a position wants.
//!
//! A symbol the gateway refuses because the connection holds its maximum
//! ([`limit_refusals`]) is taken out of the desired set at once ([`MarketSubs::on_rejected`]) and
//! not asked for again: it shows the server's price. The number of symbols the gateway kept then
//! becomes the connection's limit. The refused symbols are forgotten on every login (a reconnect
//! included), together with that limit, and whenever the symbols wanted fall below the limit,
//! where the plan is made again with them.

use std::collections::{BTreeMap, BTreeSet};

use kunlun_client::{Amount, Market, MarketRejectReason, RiskPlan, SubscribeResponse, MAX_MARKET_ITEMS};

use super::market::market_symbol;
use super::positions::PositionRow;

/// Symbols one connection subscribes at most.
pub const MARKET_SUB_LIMIT: usize = 20;

/// Requests that bring the subscriptions to what the window wants.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SubsDiff {
    /// Symbols to subscribe, in one request
    pub subscribe: Vec<String>,
    /// Symbols to unsubscribe, in one request sent before the subscribe request
    pub unsubscribe: Vec<String>,
}

impl SubsDiff {
    /// Whether nothing has to be sent.
    pub fn is_empty(&self) -> bool {
        self.subscribe.is_empty() && self.unsubscribe.is_empty()
    }
}

/// The A-share market-data subscriptions of the connection (see the module documentation).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarketSubs {
    /// The order form's symbol
    form: Option<String>,
    /// The open target dialog's symbol
    dialog: Option<String>,
    /// The positions tab's symbols, by priority
    positions: Vec<String>,
    /// The tasks tab's symbols, by priority
    tasks: Vec<String>,
    /// Most symbols to subscribe
    limit: usize,
    /// Symbols the gateway kept when it last refused one
    cap: Option<usize>,
    /// Symbols in the SDK's desired set
    sent: BTreeSet<String>,
    /// Symbols the gateway refused for the connection's limit
    refused: BTreeSet<String>,
}

impl Default for MarketSubs {
    fn default() -> Self {
        MarketSubs::new(MARKET_SUB_LIMIT)
    }
}

impl MarketSubs {
    /// Subscriptions of at most `limit` symbols (1 to [`MAX_MARKET_ITEMS`]).
    pub fn new(limit: usize) -> Self {
        MarketSubs {
            form: None,
            dialog: None,
            positions: Vec::new(),
            tasks: Vec::new(),
            limit: limit.clamp(1, MAX_MARKET_ITEMS),
            cap: None,
            sent: BTreeSet::new(),
            refused: BTreeSet::new(),
        }
    }

    /// The order form's A-share symbol, or `None`.
    pub fn set_form(&mut self, symbol: Option<String>) {
        self.form = symbol;
    }

    /// The open target dialog's A-share symbol, or `None` while no dialog names one.
    pub fn set_dialog(&mut self, symbol: Option<String>) {
        self.dialog = symbol;
    }

    /// The target dialog's symbol last set.
    pub fn dialog(&self) -> Option<&str> {
        self.dialog.as_deref()
    }

    /// The positions tab's symbols, highest priority first ([`position_candidates`]).
    pub fn set_positions(&mut self, ordered: Vec<String>) {
        self.positions = ordered;
    }

    /// The tasks tab's symbols, highest priority first; they come after every other symbol.
    pub fn set_tasks(&mut self, ordered: Vec<String>) {
        self.tasks = ordered;
    }

    /// Most symbols to subscribe now: the limit, or fewer when the gateway kept fewer.
    fn room(&self) -> usize {
        self.cap.map_or(self.limit, |c| c.min(self.limit))
    }

    /// The form's symbol, the dialog's, the positions' and then the tasks' in order, without
    /// refused ones, up to `room`.
    fn wanted(&self, room: usize) -> BTreeSet<String> {
        let mut wanted = BTreeSet::new();
        for symbol in self
            .form
            .iter()
            .chain(&self.dialog)
            .chain(&self.positions)
            .chain(&self.tasks)
        {
            if wanted.len() >= room {
                break;
            }
            if !self.refused.contains(symbol) {
                wanted.insert(symbol.clone());
            }
        }
        wanted
    }

    /// The requests that bring the SDK's desired set to what is wanted; what they ask for counts
    /// as sent from now on.
    pub fn plan(&mut self) -> SubsDiff {
        let room = self.room();
        let mut wanted = self.wanted(room);
        if wanted.len() < room && !self.refused.is_empty() {
            self.refused.clear();
            wanted = self.wanted(room);
        }
        let diff = SubsDiff {
            subscribe: wanted.difference(&self.sent).cloned().collect(),
            unsubscribe: self.sent.difference(&wanted).cloned().collect(),
        };
        self.sent = wanted;
        diff
    }

    /// The gateway refused `symbols` because the connection holds its maximum: they leave the
    /// desired set and are not asked for again. Returns the symbols to unsubscribe from the SDK.
    pub fn on_rejected(&mut self, symbols: &[String]) -> Vec<String> {
        let mut out = Vec::new();
        for symbol in symbols {
            if self.sent.remove(symbol) {
                out.push(symbol.clone());
            }
            self.refused.insert(symbol.clone());
        }
        self.cap = Some(self.sent.len());
        out
    }

    /// Logged in (also after a reconnect): refused symbols and the gateway's limit are forgotten;
    /// the SDK has sent its desired set again by itself.
    pub fn on_logged_in(&mut self) {
        self.refused.clear();
        self.cap = None;
    }

    /// Logged out: nothing is subscribed.
    pub fn reset(&mut self) {
        *self = MarketSubs::new(self.limit);
    }

    /// Whether `symbol` is in the SDK's desired set.
    pub fn is_sent(&self, symbol: &str) -> bool {
        self.sent.contains(symbol)
    }

    /// Whether the gateway refused `symbol` for the connection's limit.
    #[cfg(test)]
    pub fn is_refused(&self, symbol: &str) -> bool {
        self.refused.contains(symbol)
    }

    /// Whether `symbol`, wanted by the positions or the tasks tab, gets no market data because of
    /// the limit (cut off, or refused by the gateway).
    #[cfg(test)]
    pub fn over_limit(&self, symbol: &str) -> bool {
        let wanted = self.positions.iter().chain(&self.tasks).any(|s| s == symbol);
        self.refused.contains(symbol) || (wanted && !self.sent.contains(symbol))
    }

    /// The symbols in the SDK's desired set.
    #[cfg(test)]
    pub fn sent(&self) -> &BTreeSet<String> {
        &self.sent
    }
}

/// The A-share symbols of a subscribe answer that the gateway refused because the connection holds
/// its maximum.
pub fn limit_refusals(r: &SubscribeResponse) -> Vec<String> {
    if r.status != 0 {
        return Vec::new();
    }
    r.rejected
        .iter()
        .filter(|x| x.item.market == Market::CnA && x.reason == MarketRejectReason::ConnectionLimit.as_u8())
        .map(|x| x.item.symbol.clone())
        .collect()
}

/// The positions and plan tabs' symbols to subscribe, highest priority first: A-shares with a
/// quantity, an active target or a row of the risk plan `plan` (whose figures need a price to be
/// valued, a row or not); those with a target first, then by absolute market value (all trade
/// classes added up), then by symbol.
pub fn position_candidates(rows: &[PositionRow], plan: Option<&RiskPlan>) -> Vec<String> {
    #[derive(Default)]
    struct Candidate {
        wanted: bool,
        target: bool,
        value: Amount,
    }
    let mut by_symbol: BTreeMap<&str, Candidate> = BTreeMap::new();
    for r in rows
        .iter()
        .filter(|r| r.market == Market::CnA && market_symbol(&r.symbol).is_some())
    {
        let c = by_symbol.entry(r.symbol.as_str()).or_default();
        c.wanted |= r.qty() != 0 || r.has_target();
        c.target |= r.has_target();
        c.value += r.live.market_value.abs();
    }
    if let Some(p) = plan {
        for s in p
            .symbols
            .iter()
            .filter(|s| s.market == Market::CnA && market_symbol(&s.symbol).is_some())
        {
            by_symbol.entry(s.symbol.as_str()).or_default().wanted = true;
        }
    }
    let mut out: Vec<(&str, Candidate)> = by_symbol.into_iter().filter(|(_, c)| c.wanted).collect();
    out.sort_by(|(a, x), (b, y)| {
        y.target
            .cmp(&x.target)
            .then_with(|| y.value.cmp(&x.value))
            .then_with(|| a.cmp(b))
    });
    out.into_iter().map(|(s, _)| s.to_string()).collect()
}

#[cfg(test)]
mod tests {
    use kunlun_client::{Ccy, MarketItem, RejectedItem, TradeClass};

    use super::*;
    use crate::model::positions::LiveFigures;

    fn subs(form: Option<&str>, positions: &[&str], sent: &[&str]) -> MarketSubs {
        let mut s = MarketSubs::default();
        s.set_form(form.map(str::to_string));
        s.set_positions(positions.iter().map(|p| p.to_string()).collect());
        s.sent = sent.iter().map(|p| p.to_string()).collect();
        s
    }

    fn strings(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn plans_follow_the_form_and_the_positions() {
        let mut s = subs(Some("600519"), &["600519", "000001"], &[]);
        assert_eq!(
            s.plan(),
            SubsDiff {
                subscribe: strings(&["000001", "600519"]),
                unsubscribe: vec![]
            }
        );
        // The form moves on; 600519 stays for the position.
        let mut s = subs(Some("600000"), &["600519", "000001"], &["600519", "000001"]);
        assert_eq!(
            s.plan(),
            SubsDiff {
                subscribe: strings(&["600000"]),
                unsubscribe: vec![]
            }
        );
        // The form is cleared.
        let mut s = subs(None, &["600519"], &["600000", "600519"]);
        assert_eq!(
            s.plan(),
            SubsDiff {
                subscribe: vec![],
                unsubscribe: strings(&["600000"])
            }
        );
        // 25 positions: 20 symbols, the form's among them.
        let many: Vec<String> = (0..25).map(|i| format!("{:06}", 600_100 + i)).collect();
        let refs: Vec<&str> = std::iter::once("600519")
            .chain(many.iter().map(String::as_str))
            .collect();
        let mut s = subs(Some("600519"), &refs, &[]);
        let diff = s.plan();
        assert_eq!(diff.subscribe.len(), 20);
        assert!(diff.subscribe.contains(&"600519".to_string()));
        assert!(diff.unsubscribe.is_empty());
        let mut s = subs(Some("600519"), &refs[1..], &[]);
        let diff = s.plan();
        assert_eq!(diff.subscribe.len(), 20);
        assert!(diff.subscribe.contains(&"600519".to_string()));
        assert!(
            !diff.subscribe.contains(&many[19]),
            "the form's symbol takes the last place"
        );
        assert!(s.over_limit(&many[19]) && !s.over_limit(&many[18]));
        // Every position closed: the form's symbol stays.
        let mut s = subs(Some("600519"), &[], &["600519", "000001"]);
        assert_eq!(
            s.plan(),
            SubsDiff {
                subscribe: vec![],
                unsubscribe: strings(&["000001"])
            }
        );
    }

    #[test]
    fn plans_send_only_differences() {
        let mut s = subs(Some("600519"), &["000001"], &[]);
        assert!(!s.plan().is_empty());
        assert!(s.plan().is_empty());
        assert_eq!(s.sent().len(), 2);
        assert!(s.is_sent("000001"));
        s.reset();
        assert!(s.sent().is_empty());
        assert_eq!(s, MarketSubs::default());
        assert_eq!(MarketSubs::new(500).limit, MAX_MARKET_ITEMS);
        assert_eq!(MarketSubs::new(0).limit, 1);
    }

    #[test]
    fn refused_symbols_leave_and_are_not_asked_for_again() {
        // A gateway that keeps 3 symbols per connection.
        let mut s = subs(Some("600519"), &["000001", "000002", "000003", "000004"], &[]);
        assert_eq!(s.plan().subscribe.len(), 5);
        let unsubscribe = s.on_rejected(&strings(&["000003", "000004"]));
        assert_eq!(unsubscribe, strings(&["000003", "000004"]));
        assert!(s.is_refused("000003") && s.over_limit("000003") && !s.is_sent("000003"));
        assert!(s.plan().is_empty(), "not asked for again");
        // The form moves to another symbol: the unsubscribe frees the place it takes.
        s.set_form(Some("600000".into()));
        assert_eq!(
            s.plan(),
            SubsDiff {
                subscribe: strings(&["600000"]),
                unsubscribe: strings(&["600519"])
            }
        );
        // A position closes: the place it frees goes to the first refused symbol.
        s.set_positions(strings(&["000001", "000003", "000004"]));
        assert_eq!(
            s.plan(),
            SubsDiff {
                subscribe: strings(&["000003"]),
                unsubscribe: strings(&["000002"])
            }
        );
        assert!(!s.is_refused("000004") && s.over_limit("000004"));
        // A login forgets the refusals and the gateway's limit.
        s.on_logged_in();
        assert_eq!(
            s.plan(),
            SubsDiff {
                subscribe: strings(&["000004"]),
                unsubscribe: vec![]
            }
        );
        // A refusal of a symbol not sent changes nothing in the desired set.
        assert!(s.on_rejected(&strings(&["300750"])).is_empty());
        assert!(s.is_refused("300750"));
    }

    #[test]
    fn the_target_dialogs_symbol_is_subscribed_while_it_is_open() {
        let mut s = subs(Some("600519"), &["000001"], &[]);
        s.plan();
        // A symbol nothing else wants: subscribed while the dialog names it, released after; the
        // form's and the position's stay.
        s.set_dialog(Some("300750".into()));
        assert_eq!(s.dialog(), Some("300750"));
        assert_eq!(
            s.plan(),
            SubsDiff {
                subscribe: strings(&["300750"]),
                unsubscribe: vec![]
            }
        );
        s.set_dialog(None);
        assert_eq!(
            s.plan(),
            SubsDiff {
                subscribe: vec![],
                unsubscribe: strings(&["300750"])
            }
        );
        assert!(s.is_sent("600519") && s.is_sent("000001"));
        // The form's or a position's symbol: nothing changes, then or when the dialog closes.
        for symbol in ["600519", "000001"] {
            s.set_dialog(Some(symbol.into()));
            assert!(s.plan().is_empty(), "{symbol}");
            s.set_dialog(None);
            assert!(s.plan().is_empty(), "{symbol}");
        }
        // At the limit the dialog's symbol comes after the form's and before the positions'.
        let many: Vec<String> = (0..25).map(|i| format!("{:06}", 600_100 + i)).collect();
        let refs: Vec<&str> = many.iter().map(String::as_str).collect();
        let mut s = subs(Some("600519"), &refs, &[]);
        s.set_dialog(Some("300750".into()));
        let diff = s.plan();
        assert_eq!(diff.subscribe.len(), 20);
        assert!(diff.subscribe.contains(&"300750".to_string()) && diff.subscribe.contains(&"600519".to_string()));
        assert!(s.over_limit(&many[18]) && !s.over_limit(&many[17]));
        s.reset();
        assert_eq!(s.dialog(), None);
    }

    #[test]
    fn task_symbols_come_last_and_never_push_another_out() {
        let mut s = subs(Some("600519"), &["000001"], &[]);
        s.set_tasks(strings(&["300750", "000001"]));
        assert_eq!(
            s.plan(),
            SubsDiff {
                subscribe: strings(&["000001", "300750", "600519"]),
                unsubscribe: vec![]
            }
        );
        // The task finishes: its symbol goes unless something else keeps it.
        s.set_tasks(strings(&["000001"]));
        assert_eq!(
            s.plan(),
            SubsDiff {
                subscribe: vec![],
                unsubscribe: strings(&["300750"])
            }
        );
        assert!(s.is_sent("000001"));
        // At the limit the tasks' symbols take the places left after the positions'.
        let many: Vec<String> = (0..19).map(|i| format!("{:06}", 600_100 + i)).collect();
        let refs: Vec<&str> = many.iter().map(String::as_str).collect();
        let mut s = subs(Some("600519"), &refs, &[]);
        s.set_tasks(strings(&["300750", "688981"]));
        let diff = s.plan();
        assert_eq!(diff.subscribe.len(), 20);
        assert!(
            many.iter().all(|m| diff.subscribe.contains(m)),
            "every position keeps its place"
        );
        assert!(s.over_limit("300750") && s.over_limit("688981"));
        // A position closes: the first task's symbol takes its place.
        s.set_positions(many[1..].to_vec());
        assert_eq!(
            s.plan(),
            SubsDiff {
                subscribe: strings(&["300750"]),
                unsubscribe: vec![many[0].clone()]
            }
        );
        s.reset();
        s.set_form(None);
        assert!(s.plan().is_empty(), "a reset forgets the tasks' symbols");
    }

    #[test]
    fn a_position_closed_without_a_target_is_unsubscribed_but_not_the_form() {
        let mut s = subs(Some("600519"), &["600519", "000001"], &[]);
        s.plan();
        s.set_positions(vec![]);
        assert_eq!(
            s.plan(),
            SubsDiff {
                subscribe: vec![],
                unsubscribe: strings(&["000001"])
            }
        );
        assert!(s.is_sent("600519"));
    }

    #[test]
    fn only_limit_refusals_of_a_shares_count() {
        let item = |m: Market, s: &str| MarketItem::new(m, s);
        let r = SubscribeResponse {
            request_id: 1,
            status: 0,
            active: vec![item(Market::CnA, "600519")],
            rejected: vec![
                RejectedItem {
                    item: item(Market::CnA, "000001"),
                    reason: MarketRejectReason::ConnectionLimit.as_u8(),
                },
                RejectedItem {
                    item: item(Market::CnA, "000002"),
                    reason: MarketRejectReason::UnknownSymbol.as_u8(),
                },
                RejectedItem {
                    item: item(Market::CnA, "000003"),
                    reason: MarketRejectReason::NotSubscribed.as_u8(),
                },
                RejectedItem {
                    item: item(Market::Fx, "EURUSD"),
                    reason: MarketRejectReason::ConnectionLimit.as_u8(),
                },
            ],
        };
        assert_eq!(limit_refusals(&r), strings(&["000001"]));
        assert!(limit_refusals(&SubscribeResponse { status: 4004, ..r }).is_empty());
    }

    fn row(symbol: &str, market: Market, qty: i64, value: &str, target: bool) -> PositionRow {
        let position = (qty != 0 || !target).then(|| {
            let mut p = kunlun_client::PositionSnapshot {
                market,
                symbol: symbol.into(),
                trade_class: TradeClass::Cash,
                ccy: Ccy::CNY,
                trading_day: 20_261_109,
                q_open: qty,
                qty,
                lots: 1,
                cost: Amount::ZERO,
                avg_cost: None,
                avg_px: None,
                mark: None,
                mark_kind: kunlun_client::MarkKind::None,
                mark_ts_us: 0,
                mark_stale: false,
                prev_close: None,
                fifo_rev: 0,
                figures: Default::default(),
            };
            p.figures.market_value = value.parse().unwrap();
            p
        });
        let target = target.then(|| kunlun_client::TargetSnapshot {
            market,
            symbol: symbol.into(),
            ccy: Ccy::CNY,
            trading_day: 20_261_109,
            side: Some(kunlun_client::Side::Buy),
            amount: "100000".parse().unwrap(),
            rev: 1,
            set_us: 0,
            set_session_id: 0,
            source: kunlun_client::TargetSource::Client,
            prev_side: None,
            prev_amount: Amount::ZERO,
            legs_day: 0,
            day_buy_qty: 0,
            day_buy_amt: Amount::ZERO,
            day_sell_qty: 0,
            day_sell_amt: Amount::ZERO,
            note: String::new(),
        });
        PositionRow {
            market,
            symbol: symbol.into(),
            trade_class: TradeClass::Cash,
            ccy: Ccy::CNY,
            position,
            target,
            intraday: None,
            round: None,
            drawdown: None,
            live: LiveFigures {
                market_value: value.parse().unwrap(),
                ..LiveFigures::default()
            },
        }
    }

    #[test]
    fn candidates_are_a_shares_held_or_targeted_by_priority() {
        let mut margin = row("600036", Market::CnA, 100, "3000", false);
        margin.trade_class = TradeClass::MarginBuy;
        let rows = [
            row("000001", Market::CnA, 1_000, "10000", false),
            row("600519", Market::CnA, 2_800, "4788000", false),
            row("300750", Market::CnA, 0, "0", true),
            row("688981", Market::CnA, 100, "5000", true),
            row("600000", Market::CnA, 0, "0", false),
            row("EURUSD", Market::Fx, 100_000, "108000", false),
            row("600036", Market::CnA, -200, "-20000", false),
            margin,
            row("ABC", Market::CnA, 100, "1", false),
        ];
        assert_eq!(
            position_candidates(&rows, None),
            strings(&["688981", "300750", "600519", "600036", "000001"])
        );
        // The risk plan's A-share symbols are wanted too, a row or not, after the targets and by
        // value: 600000 flat, 601988 without a row; its FX symbol is not an A-share.
        let mut plan = crate::model::risk::tests::plan(20_261_110, true);
        for (i, symbol) in ["600000", "601988"].into_iter().enumerate() {
            plan.symbols[i].symbol = symbol.into();
        }
        assert_eq!(
            position_candidates(&rows, Some(&plan)),
            strings(&["688981", "300750", "600519", "600036", "000001", "600000", "601988"])
        );
    }
}
