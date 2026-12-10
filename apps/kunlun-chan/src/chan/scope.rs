//! What the character may touch. Three rules and nothing else: only A-shares, nothing the account
//! has a target or a task for, and a new position only from the watch list. Pure.

use kunlun_trading_app::model::market::market_symbol;

use super::decision::{Action, Decision};
use super::view::{AccountView, Restriction};
use super::watchlist::{WatchError, Watchlist};

/// Why a decision was not carried out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    /// The symbol is not an A-share
    NotAShare,
    /// The account has a target or a task for the symbol
    Restricted(Restriction),
    /// A new position in a symbol that is not on the watch list
    NotWatched,
    /// Nothing is left to send after the fixing
    QtyZero,
    /// A limit price that rounds to nothing
    BadPrice,
    /// The program is paused
    Paused,
    /// The order is not one of the account's open orders
    UnknownOrder,
    /// The watch list does not take the symbol
    WatchRejected(WatchError),
    /// The symbol to take off is not on the watch list
    NotOnList,
    /// There is no connection to send through
    NoSession,
}

/// The answer of [`check`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Go on
    Allow,
    /// Do nothing, and say why
    Deny(SkipReason),
}

/// Whether the account holds `symbol` or has a buy of it open.
fn held_or_buying(view: &AccountView, symbol: &str) -> bool {
    view.holding(symbol).is_some()
        || view
            .orders
            .iter()
            .any(|o| o.symbol == symbol && o.is_open() && o.side == kunlun_client::Side::Buy)
}

/// Whether `d` may be carried out on `view` with the watch list `watch`.
pub fn check(d: &Decision, view: &AccountView, watch: &Watchlist) -> Verdict {
    // A cancel names an order; the order's symbol is what the rules look at.
    let symbol: Option<String> = match d.action {
        Action::Cancel => {
            let Some(order) = d
                .order_id
                .and_then(|id| view.orders.iter().find(|o| o.order_id == Some(id) && o.is_open()))
            else {
                return Verdict::Deny(SkipReason::UnknownOrder);
            };
            Some(order.symbol.clone())
        }
        Action::Hold => return Verdict::Allow,
        _ => d.symbol.clone(),
    };
    let Some(symbol) = symbol else {
        return Verdict::Deny(SkipReason::NotAShare);
    };
    if market_symbol(&symbol).is_none() {
        return Verdict::Deny(SkipReason::NotAShare);
    }
    let trades = matches!(d.action, Action::Buy | Action::Sell | Action::Cancel);
    if trades {
        if let Some(r) = view.restricted.get(&symbol) {
            return Verdict::Deny(SkipReason::Restricted(*r));
        }
    }
    match d.action {
        Action::Buy if !held_or_buying(view, &symbol) && !watch.contains(&symbol) => {
            Verdict::Deny(SkipReason::NotWatched)
        }
        _ => Verdict::Allow,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use kunlun_client::{OrdStatus, Side};

    use super::*;
    use crate::chan::decision::PriceSpec;
    use crate::chan::view::{Holding, OrderView, Origin};
    use crate::chan::watchlist::AddedBy;

    fn decision(action: Action, symbol: &str) -> Decision {
        Decision {
            action,
            symbol: Some(symbol.to_string()),
            qty: Some(100),
            price: Some(PriceSpec::Market),
            order_id: None,
            rule: None,
            confidence: None,
        }
    }

    fn order(id: u64, symbol: &str, side: Side, status: OrdStatus) -> OrderView {
        OrderView {
            order_id: Some(id),
            client_ref: None,
            symbol: symbol.to_string(),
            side,
            ord_type: None,
            price: None,
            qty: 100,
            cum_qty: 0,
            leaves_qty: 100,
            avg_px: None,
            status,
            queued: false,
            release_at_us: None,
            origin: Origin::Player,
            updated_us: 0,
            reject: None,
            cancel_sent: false,
        }
    }

    fn holding(symbol: &str) -> Holding {
        Holding {
            symbol: symbol.to_string(),
            name: None,
            qty: 500,
            q_open: 500,
            sellable_today: 500,
            avg_cost: None,
            last: None,
            prev_close: None,
            unrealized: None,
            has_target: false,
        }
    }

    fn view() -> AccountView {
        AccountView {
            holdings: vec![holding("000001")],
            orders: vec![order(9001, "600519", Side::Buy, OrdStatus::New)],
            restricted: BTreeMap::from([
                ("002594".to_string(), Restriction::Target),
                ("300750".to_string(), Restriction::Task),
            ]),
            ..AccountView::default()
        }
    }

    fn watch(symbols: &[&str]) -> Watchlist {
        let mut w = Watchlist::default();
        for s in symbols {
            w.add(s, AddedBy::Player, 1, None).unwrap();
        }
        w
    }

    #[test]
    fn scope_denies_non_a_shares_and_restricted_symbols_for_every_action() {
        let (v, w) = (view(), watch(&["600519", "002594", "300750"]));
        let all = [Action::Buy, Action::Sell];
        for action in all {
            // Not an A-share code, whatever the action.
            for symbol in ["EURUSD", "60051", "AAPL", "12345A"] {
                assert_eq!(
                    check(&decision(action, symbol), &v, &w),
                    Verdict::Deny(SkipReason::NotAShare),
                    "{action:?} {symbol}"
                );
            }
            // A symbol with a target or a task is not touched.
            assert_eq!(
                check(&decision(action, "002594"), &v, &w),
                Verdict::Deny(SkipReason::Restricted(Restriction::Target)),
                "{action:?}"
            );
            assert_eq!(
                check(&decision(action, "300750"), &v, &w),
                Verdict::Deny(SkipReason::Restricted(Restriction::Task)),
                "{action:?}"
            );
        }
        // A cancel is judged by the symbol of the order it names.
        let mut v = view();
        v.orders.push(order(9002, "002594", Side::Sell, OrdStatus::New));
        v.orders.push(order(9003, "000001", Side::Sell, OrdStatus::New));
        let cancel = |id| Decision {
            order_id: Some(id),
            ..Decision {
                action: Action::Cancel,
                symbol: None,
                qty: None,
                price: None,
                order_id: None,
                rule: None,
                confidence: None,
            }
        };
        assert_eq!(
            check(&cancel(9002), &v, &w),
            Verdict::Deny(SkipReason::Restricted(Restriction::Target))
        );
        assert_eq!(check(&cancel(9003), &v, &w), Verdict::Allow);
        assert_eq!(check(&cancel(777), &v, &w), Verdict::Deny(SkipReason::UnknownOrder));
        // An order that ended cannot be cancelled.
        v.orders.push(order(9004, "000001", Side::Buy, OrdStatus::Filled));
        assert_eq!(check(&cancel(9004), &v, &w), Verdict::Deny(SkipReason::UnknownOrder));
        // Hold and the watch list work on a restricted symbol: nothing is traded.
        assert_eq!(check(&decision(Action::Watch, "002594"), &v, &w), Verdict::Allow);
        assert_eq!(check(&decision(Action::Unwatch, "002594"), &v, &w), Verdict::Allow);
        assert_eq!(check(&decision(Action::Hold, "002594"), &v, &w), Verdict::Allow);
        assert_eq!(
            check(&decision(Action::Watch, "EURUSD"), &v, &w),
            Verdict::Deny(SkipReason::NotAShare)
        );
    }

    #[test]
    fn scope_allows_adding_to_a_holding_but_a_new_entry_needs_the_watchlist() {
        let v = view();
        let none = watch(&[]);
        // 000001 is held: adding to it needs no watch.
        assert_eq!(check(&decision(Action::Buy, "000001"), &v, &none), Verdict::Allow);
        // 600519 has an open buy: it goes on without the list.
        assert_eq!(check(&decision(Action::Buy, "600519"), &v, &none), Verdict::Allow);
        // 600036 is neither held nor bought: only the list lets it in.
        assert_eq!(
            check(&decision(Action::Buy, "600036"), &v, &none),
            Verdict::Deny(SkipReason::NotWatched)
        );
        assert_eq!(
            check(&decision(Action::Buy, "600036"), &v, &watch(&["600036"])),
            Verdict::Allow
        );
        // Selling asks nothing of the list.
        assert_eq!(check(&decision(Action::Sell, "000001"), &v, &none), Verdict::Allow);
        // A buy that ended counts for nothing.
        let mut v = view();
        v.orders = vec![order(1, "600036", Side::Buy, OrdStatus::Canceled)];
        assert_eq!(
            check(&decision(Action::Buy, "600036"), &v, &none),
            Verdict::Deny(SkipReason::NotWatched)
        );
    }

    #[test]
    fn scope_lets_her_unwatch_a_player_added_symbol() {
        let v = view();
        let w = watch(&["600036"]);
        assert_eq!(check(&decision(Action::Unwatch, "600036"), &v, &w), Verdict::Allow);
        assert_eq!(check(&decision(Action::Watch, "300059"), &v, &w), Verdict::Allow);
        // The list itself is the executor's: this only says the symbol is one the character may name.
        assert!(w.get("600036").is_some_and(|i| i.by == AddedBy::Player));
    }
}
