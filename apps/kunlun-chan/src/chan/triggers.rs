//! What asks for a decision round between the fixed times: a rule that holds, a gap, a breakout on
//! heavy volume, an order that changed. A trigger only asks; it does nothing by itself, and no price
//! level of a holding is watched. Pure.

use std::collections::BTreeSet;

use super::events::OrderEvent;
use super::signals::{Rule, Signal};
use super::view::{AccountView, Origin};

/// How long a rule's bar is remembered, in microseconds.
const REMEMBER_US: u64 = 3 * 24 * 3_600 * 1_000_000;

/// What happened to an order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum AccountEventKind {
    /// A fill
    Fill,
    /// The order ended
    Done,
    /// The order or a request against it was rejected
    Rejected,
    /// A cancel was sent
    CancelSent,
    /// An order of the player or of another terminal appeared
    Appeared(Origin),
}

/// A reason to look at the market again.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Trigger {
    /// A rule holds on the bar that just completed
    NewSignal {
        /// The symbol
        symbol: String,
        /// The rule
        rule: Rule,
    },
    /// The day's first bar opened 2% or more from the close before
    Gap {
        /// The symbol
        symbol: String,
    },
    /// A bar on heavy volume closed above the high of the one before
    VolumeBreakout {
        /// The symbol
        symbol: String,
    },
    /// An order changed
    AccountEvent {
        /// How
        kind: AccountEventKind,
        /// The symbol
        symbol: String,
    },
}

impl Trigger {
    /// The symbol the trigger is about.
    pub fn symbol(&self) -> &str {
        match self {
            Trigger::NewSignal { symbol, .. }
            | Trigger::Gap { symbol }
            | Trigger::VolumeBreakout { symbol }
            | Trigger::AccountEvent { symbol, .. } => symbol,
        }
    }
}

/// What one symbol's bars say.
#[derive(Debug, Clone, Default)]
pub struct SymbolState {
    /// The symbol
    pub symbol: String,
    /// The rules that hold on its last completed bar
    pub signals: Vec<Signal>,
    /// Its first bar of the day opened with a gap
    pub gap: bool,
    /// End of the last completed bar when it was a breakout on heavy volume
    pub breakout_bar: Option<i64>,
}

/// Everything [`detect`] looks at.
#[derive(Debug, Clone, Copy)]
pub struct TriggerInput<'a> {
    /// The time
    pub now_us: u64,
    /// The account
    pub view: &'a AccountView,
    /// The symbols with bars
    pub symbols: &'a [SymbolState],
    /// What happened to the orders since the last look
    pub events: &'a [OrderEvent],
}

/// What was told already, so that one cause asks once.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TriggerMemory {
    /// The bars a rule was told for: symbol, rule, end of the bar
    rules: BTreeSet<(String, Rule, i64)>,
    /// The days a gap was told for
    gaps: BTreeSet<(String, u32)>,
    /// The bars a breakout was told for
    breakouts: BTreeSet<(String, i64)>,
}

/// The triggers of the moment, and the memory with them told.
pub fn detect(input: &TriggerInput<'_>, prev: &TriggerMemory) -> (Vec<Trigger>, TriggerMemory) {
    let mut memory = prev.clone();
    let now = input.now_us;
    memory
        .rules
        .retain(|(_, _, end)| u64::try_from(*end).unwrap_or(0) + REMEMBER_US > now);
    let mut out: Vec<Trigger> = Vec::new();
    let free = |symbol: &str| !input.view.restricted.contains_key(symbol);

    for s in input.symbols.iter().filter(|s| free(&s.symbol)) {
        for sig in &s.signals {
            if memory.rules.insert((s.symbol.clone(), sig.rule, sig.bar_end_us)) {
                out.push(Trigger::NewSignal {
                    symbol: s.symbol.clone(),
                    rule: sig.rule,
                });
            }
        }
        if s.gap && memory.gaps.insert((s.symbol.clone(), input.view.day)) {
            out.push(Trigger::Gap {
                symbol: s.symbol.clone(),
            });
        }
        if let Some(bar) = s.breakout_bar {
            if memory.breakouts.insert((s.symbol.clone(), bar)) {
                out.push(Trigger::VolumeBreakout {
                    symbol: s.symbol.clone(),
                });
            }
        }
    }

    for event in input.events {
        let (kind, order) = match event {
            OrderEvent::Fill { order, .. } => (AccountEventKind::Fill, order),
            OrderEvent::Done { order } => (AccountEventKind::Done, order),
            OrderEvent::Rejected { order, .. } => (AccountEventKind::Rejected, order),
            OrderEvent::CancelSent { order } => (AccountEventKind::CancelSent, order),
            OrderEvent::Appeared { order } if order.origin != Origin::Chan => {
                (AccountEventKind::Appeared(order.origin), order)
            }
            _ => continue,
        };
        if !free(&order.symbol) {
            continue;
        }
        let trigger = Trigger::AccountEvent {
            kind,
            symbol: order.symbol.clone(),
        };
        if !out.contains(&trigger) {
            out.push(trigger);
        }
    }
    (out, memory)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use kunlun_client::{OrdStatus, Side};

    use kunlun_client::Price;

    use super::*;
    use crate::chan::view::{Holding, OrderView, Restriction};

    const T0: u64 = 1_800_000_000_000_000;
    const MIN: u64 = 60_000_000;

    fn px(text: &str) -> Price {
        text.parse().unwrap()
    }

    fn signal(symbol: &str, rule: Rule, bar_end_us: i64) -> Signal {
        Signal {
            rule,
            symbol: symbol.to_string(),
            bar_end_us,
            entry: px("1"),
            volume_ratio: None,
            text: String::new(),
        }
    }

    fn holding(symbol: &str, cost: &str, last: &str) -> Holding {
        Holding {
            symbol: symbol.to_string(),
            name: None,
            qty: 500,
            q_open: 500,
            sellable_today: 500,
            avg_cost: Some(px(cost)),
            last: Some(px(last)),
            prev_close: None,
            unrealized: None,
            has_target: false,
        }
    }

    fn order(symbol: &str, origin: Origin) -> OrderView {
        OrderView {
            order_id: Some(1),
            client_ref: None,
            symbol: symbol.to_string(),
            side: Side::Buy,
            ord_type: None,
            price: None,
            qty: 100,
            cum_qty: 0,
            leaves_qty: 100,
            avg_px: None,
            status: OrdStatus::New,
            queued: false,
            release_at_us: None,
            origin,
            updated_us: 0,
            reject: None,
            cancel_sent: false,
        }
    }

    fn run(
        view: &AccountView,
        symbols: &[SymbolState],
        events: &[OrderEvent],
        now_us: u64,
        memory: &TriggerMemory,
    ) -> (Vec<Trigger>, TriggerMemory) {
        detect(
            &TriggerInput {
                now_us,
                view,
                symbols,
                events,
            },
            memory,
        )
    }

    #[test]
    fn triggers_cool_down_per_symbol_and_deduplicate_signals() {
        let view = AccountView {
            day: 20_261_209,
            holdings: vec![holding("000001", "10.00", "10.10")],
            ..AccountView::default()
        };
        let sym = |bar| SymbolState {
            symbol: "600519".to_string(),
            signals: vec![signal("600519", Rule::R2, T0 as i64 + bar)],
            gap: true,
            breakout_bar: Some(T0 as i64 + bar),
        };

        // The first look: the rule, the gap, the breakout; the holding asks for nothing.
        let (t, m) = run(&view, &[sym(100)], &[], T0, &TriggerMemory::default());
        assert_eq!(
            t,
            vec![
                Trigger::NewSignal {
                    symbol: "600519".into(),
                    rule: Rule::R2
                },
                Trigger::Gap {
                    symbol: "600519".into()
                },
                Trigger::VolumeBreakout {
                    symbol: "600519".into()
                },
            ]
        );
        // The same bar again: nothing. A new bar: the rule and the breakout, but the gap was told today.
        let (t, m) = run(&view, &[sym(100)], &[], T0 + MIN, &m);
        assert!(t.is_empty(), "{t:?}");
        let (t, m) = run(&view, &[sym(200)], &[], T0 + 5 * MIN, &m);
        assert_eq!(
            t,
            vec![
                Trigger::NewSignal {
                    symbol: "600519".into(),
                    rule: Rule::R2
                },
                Trigger::VolumeBreakout {
                    symbol: "600519".into()
                },
            ]
        );
        // Another day tells the gap again.
        let next = AccountView {
            day: 20_261_210,
            ..view.clone()
        };
        let (t, _) = run(&next, &[sym(200)], &[], T0 + 24 * 60 * MIN, &m);
        assert_eq!(
            t,
            vec![Trigger::Gap {
                symbol: "600519".into()
            }]
        );

        // A holding far under its cost or far over it asks for nothing: no level of it is watched.
        for last in ["5.00", "9.30", "10.80", "20.00"] {
            let held = AccountView {
                holdings: vec![holding("000001", "10.00", last)],
                ..view.clone()
            };
            let (t, _) = run(&held, &[], &[], T0, &TriggerMemory::default());
            assert!(t.is_empty(), "{last}: {t:?}");
        }
    }

    #[test]
    fn triggers_ask_for_what_happened_to_an_order() {
        let view = AccountView {
            holdings: vec![
                holding("000001", "10.00", "10.80"),
                holding("600036", "30.00", "31.00"),
                holding("002594", "200.00", "150.00"),
            ],
            restricted: BTreeMap::from([("002594".to_string(), Restriction::Target)]),
            ..AccountView::default()
        };
        let events = [
            OrderEvent::Fill {
                order: order("000001", Origin::Chan),
                qty: 100,
                price: None,
            },
            OrderEvent::Appeared {
                order: order("600036", Origin::Player),
            },
            OrderEvent::Appeared {
                order: order("600036", Origin::Chan),
            },
            OrderEvent::Rejected {
                order: order("002594", Origin::Chan),
                reason: "x".to_string(),
            },
            OrderEvent::Queued {
                order: order("600036", Origin::Player),
            },
        ];
        let (t, _) = run(&view, &[], &events, T0, &TriggerMemory::default());
        assert_eq!(
            t,
            vec![
                Trigger::AccountEvent {
                    kind: AccountEventKind::Fill,
                    symbol: "000001".into()
                },
                Trigger::AccountEvent {
                    kind: AccountEventKind::Appeared(Origin::Player),
                    symbol: "600036".into()
                },
            ],
            "the restricted symbol asks for nothing, her own new orders are no news"
        );
    }

    #[test]
    fn a_restricted_symbol_raises_no_trigger_at_all() {
        let view = AccountView {
            restricted: BTreeMap::from([("600519".to_string(), Restriction::Task)]),
            ..AccountView::default()
        };
        let s = SymbolState {
            symbol: "600519".to_string(),
            signals: vec![signal("600519", Rule::R1, 1)],
            gap: true,
            breakout_bar: Some(1),
        };
        let (t, _) = run(&view, &[s], &[], T0, &TriggerMemory::default());
        assert!(t.is_empty());
    }
}
