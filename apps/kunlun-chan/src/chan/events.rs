//! What happened to the account's orders between two looks: the differences of two lists of
//! [`OrderView`], told as events. The rules are pure: they take the two lists and nothing else.

use std::collections::BTreeMap;

use kunlun_client::Price;

use super::view::OrderView;

/// One thing that happened to an order.
#[derive(Debug, Clone, PartialEq)]
pub enum OrderEvent {
    /// The order was seen for the first time
    Appeared {
        /// The order
        order: OrderView,
    },
    /// The order waits in the off-hours queue
    Queued {
        /// The order
        order: OrderView,
    },
    /// The order left the queue without having ended
    Released {
        /// The order
        order: OrderView,
    },
    /// More of the order was filled
    Fill {
        /// The order
        order: OrderView,
        /// Shares filled since the last look
        qty: u64,
        /// Their average price, when the order's average price allows it
        price: Option<Price>,
    },
    /// The order ended: filled, cancelled, rejected or expired
    Done {
        /// The order
        order: OrderView,
    },
    /// A new rejection of the order or of a request against it
    Rejected {
        /// The order
        order: OrderView,
        /// The server's text
        reason: String,
    },
    /// A cancel was sent from this window
    CancelSent {
        /// The order
        order: OrderView,
    },
}

/// How an order is told from the others while it may not have an order ID yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum OrderKey {
    Id(u64),
    Ref(u32),
}

impl OrderKey {
    fn of(order: &OrderView) -> Option<OrderKey> {
        match (order.order_id, order.client_ref) {
            (Some(id), _) => Some(OrderKey::Id(id)),
            (None, Some(r)) => Some(OrderKey::Ref(r)),
            (None, None) => None,
        }
    }
}

/// The orders as of the last look.
#[derive(Debug, Clone, Default)]
pub struct Differ {
    prev: BTreeMap<OrderKey, OrderView>,
    seeded: bool,
}

/// The average price of the shares filled between two looks: the difference of the two
/// fills' total value over the difference of their quantities, rounded to the finer of the two
/// scales; `None` without the newer average price or a larger quantity.
fn partial_price(old: (u64, Option<Price>), new: (u64, Option<Price>)) -> Option<Price> {
    let ((old_qty, old_avg), (new_qty, new_avg)) = (old, new);
    let new_avg = new_avg?;
    let dq = i128::from(new_qty.checked_sub(old_qty).filter(|d| *d > 0)?);
    let scale = old_avg.map_or(new_avg.scale, |a| a.scale.max(new_avg.scale));
    let at = |p: Price| i128::from(p.mantissa) * 10i128.pow(u32::from(scale - p.scale));
    let total_new = i128::from(new_qty) * at(new_avg);
    let total_old = match (old_qty, old_avg) {
        (0, _) => 0,
        (q, Some(a)) => i128::from(q) * at(a),
        (_, None) => return None,
    };
    let diff = total_new - total_old;
    // Rounded half away from zero.
    let half = dq / 2;
    let mantissa = if diff >= 0 {
        (diff + half) / dq
    } else {
        (diff - half) / dq
    };
    Price::new(i64::try_from(mantissa).ok()?, scale)
}

impl Differ {
    /// The events that turn the orders of the last look into `now`. The first look after a login
    /// only learns the orders: nothing is new about what was already there.
    pub fn step(&mut self, now: &[OrderView]) -> Vec<OrderEvent> {
        let mut next: BTreeMap<OrderKey, OrderView> = BTreeMap::new();
        let mut events = Vec::new();
        let mut chronological: Vec<&OrderView> = now.iter().collect();
        chronological.sort_by_key(|o| (o.updated_us, o.order_id, o.client_ref));
        for order in chronological {
            let Some(key) = OrderKey::of(order) else {
                continue;
            };
            // An order whose ID came back since the last look is the one known by its `client_ref`.
            let before = self.prev.remove(&key).or_else(|| match (key, order.client_ref) {
                (OrderKey::Id(_), Some(r)) => self.prev.remove(&OrderKey::Ref(r)),
                _ => None,
            });
            if self.seeded {
                events.extend(Self::changes(before.as_ref(), order));
            }
            next.insert(key, order.clone());
        }
        self.prev = next;
        self.seeded = true;
        events
    }

    /// What `order` did since `before` (`None`: it was not there).
    fn changes(before: Option<&OrderView>, order: &OrderView) -> Vec<OrderEvent> {
        let mut out = Vec::new();
        let (was_queued, was_over, filled, avg, reject, cancel_sent) =
            before.map_or((false, false, 0, None, None, false), |b| {
                (
                    b.queued,
                    !b.is_open(),
                    b.cum_qty,
                    b.avg_px,
                    b.reject.as_deref(),
                    b.cancel_sent,
                )
            });
        if before.is_none() {
            out.push(OrderEvent::Appeared { order: order.clone() });
        }
        if order.queued && !was_queued {
            out.push(OrderEvent::Queued { order: order.clone() });
        }
        if before.is_some() && was_queued && !order.queued && order.is_open() {
            out.push(OrderEvent::Released { order: order.clone() });
        }
        if order.cum_qty > filled {
            out.push(OrderEvent::Fill {
                order: order.clone(),
                qty: order.cum_qty - filled,
                price: partial_price((filled, avg), (order.cum_qty, order.avg_px)),
            });
        }
        if let Some(text) = order.reject.as_deref().filter(|t| Some(*t) != reject) {
            out.push(OrderEvent::Rejected {
                order: order.clone(),
                reason: text.to_string(),
            });
        }
        if order.cancel_sent && !cancel_sent && order.is_open() {
            out.push(OrderEvent::CancelSent { order: order.clone() });
        }
        if !order.is_open() && !was_over {
            out.push(OrderEvent::Done { order: order.clone() });
        }
        out
    }

    /// Forgets the orders: the next look only learns them (another account logs in).
    pub fn reset(&mut self) {
        *self = Differ::default();
    }

    /// Whether a look was made since the last reset.
    pub fn is_seeded(&self) -> bool {
        self.seeded
    }
}

#[cfg(test)]
mod tests {
    use kunlun_client::{OrdStatus, Side};

    use super::super::view::Origin;
    use super::*;

    fn px(text: &str) -> Option<Price> {
        Some(text.parse().unwrap())
    }

    fn order(id: Option<u64>, client_ref: Option<u32>, status: OrdStatus) -> OrderView {
        OrderView {
            order_id: id,
            client_ref,
            symbol: "600519".into(),
            side: Side::Buy,
            ord_type: None,
            price: px("1500.00"),
            qty: 300,
            cum_qty: 0,
            leaves_qty: 300,
            avg_px: None,
            status,
            queued: false,
            release_at_us: None,
            origin: Origin::Player,
            updated_us: 1,
            reject: None,
            cancel_sent: false,
        }
    }

    fn kinds(events: &[OrderEvent]) -> Vec<&'static str> {
        events
            .iter()
            .map(|e| match e {
                OrderEvent::Appeared { .. } => "appeared",
                OrderEvent::Queued { .. } => "queued",
                OrderEvent::Released { .. } => "released",
                OrderEvent::Fill { .. } => "fill",
                OrderEvent::Done { .. } => "done",
                OrderEvent::Rejected { .. } => "rejected",
                OrderEvent::CancelSent { .. } => "cancel_sent",
            })
            .collect()
    }

    #[test]
    fn differ_learns_the_first_snapshot_without_events() {
        let mut d = Differ::default();
        assert!(!d.is_seeded());
        let orders = [
            order(Some(1), None, OrdStatus::New),
            order(Some(2), None, OrdStatus::Filled),
        ];
        assert!(d.step(&orders).is_empty());
        assert!(d.is_seeded());
        assert!(d.step(&orders).is_empty(), "nothing changed");
        // After a reset the next look learns again.
        d.reset();
        assert!(d.step(&[order(Some(3), None, OrdStatus::New)]).is_empty());
        assert_eq!(
            kinds(&d.step(&[
                order(Some(3), None, OrdStatus::New),
                order(Some(4), None, OrdStatus::New)
            ])),
            ["appeared"]
        );
    }

    #[test]
    fn differ_reports_appearance_queue_release_fill_and_done() {
        let mut d = Differ::default();
        d.step(&[]);
        // A queued order from another terminal is seen: it appeared and it waits.
        let mut o = order(Some(7), None, OrdStatus::PendingNew);
        o.queued = true;
        o.origin = Origin::Other;
        let events = d.step(std::slice::from_ref(&o));
        assert_eq!(kinds(&events), ["appeared", "queued"]);
        // It leaves the queue.
        o.queued = false;
        o.status = OrdStatus::New;
        o.updated_us = 2;
        assert_eq!(kinds(&d.step(std::slice::from_ref(&o))), ["released"]);
        // It fills in part, then wholly.
        o.status = OrdStatus::PartiallyFilled;
        (o.cum_qty, o.leaves_qty, o.avg_px, o.updated_us) = (100, 200, px("1500.00"), 3);
        let events = d.step(std::slice::from_ref(&o));
        assert!(
            matches!(&events[..], [OrderEvent::Fill { qty: 100, price, .. }] if *price == px("1500.00")),
            "{events:?}"
        );
        o.status = OrdStatus::Filled;
        (o.cum_qty, o.leaves_qty, o.avg_px, o.updated_us) = (300, 0, px("1500.50"), 4);
        let events = d.step(std::slice::from_ref(&o));
        assert_eq!(kinds(&events), ["fill", "done"]);
        // Nothing more happens to an order that ended.
        assert!(d.step(std::slice::from_ref(&o)).is_empty());
        // A cancel sent and a rejection are told once each.
        let mut c = order(Some(8), None, OrdStatus::New);
        d.step(std::slice::from_ref(&c));
        c.cancel_sent = true;
        c.updated_us = 5;
        assert_eq!(kinds(&d.step(std::slice::from_ref(&c))), ["cancel_sent"]);
        assert!(d.step(std::slice::from_ref(&c)).is_empty());
        c.status = OrdStatus::Rejected;
        c.reject = Some("price outside the limits".into());
        c.updated_us = 6;
        let events = d.step(std::slice::from_ref(&c));
        assert_eq!(kinds(&events), ["rejected", "done"]);
        assert!(matches!(&events[0], OrderEvent::Rejected { reason, .. } if reason == "price outside the limits"));
        // An order first seen already filled is told as appeared, filled and done.
        let mut f = order(Some(9), None, OrdStatus::Filled);
        (f.cum_qty, f.leaves_qty, f.avg_px) = (300, 0, px("1499.00"));
        assert_eq!(kinds(&d.step(&[f])), ["appeared", "fill", "done"]);
    }

    #[test]
    fn differ_computes_the_price_of_a_partial_fill() {
        let mut d = Differ::default();
        d.step(&[]);
        let mut o = order(Some(1), None, OrdStatus::New);
        d.step(std::slice::from_ref(&o));
        let fill = |events: Vec<OrderEvent>| match events.as_slice() {
            [OrderEvent::Fill { qty, price, .. }] => (*qty, *price),
            other => panic!("{other:?}"),
        };
        // 100 shares at 10.00, then 200 more: the average becomes 10.40, so the 200 cost 10.60 each.
        o.status = OrdStatus::PartiallyFilled;
        (o.cum_qty, o.avg_px) = (100, px("10.00"));
        assert_eq!(fill(d.step(std::slice::from_ref(&o))), (100, px("10.00")));
        (o.cum_qty, o.avg_px) = (300, px("10.40"));
        assert_eq!(fill(d.step(std::slice::from_ref(&o))), (200, px("10.60")));
        // A finer average price keeps its scale and rounds half away from zero.
        (o.cum_qty, o.avg_px) = (307, px("10.4099"));
        assert_eq!(fill(d.step(std::slice::from_ref(&o))), (7, px("10.8342")));
        // No average price: the quantity is told, the price is not.
        (o.cum_qty, o.avg_px) = (400, None);
        assert_eq!(fill(d.step(std::slice::from_ref(&o))), (93, None));
    }

    #[test]
    fn differ_follows_an_order_from_client_ref_to_order_id_without_a_second_appearance() {
        let mut d = Differ::default();
        d.step(&[]);
        let pending = order(None, Some(5), OrdStatus::PendingNew);
        assert_eq!(kinds(&d.step(std::slice::from_ref(&pending))), ["appeared"]);
        assert!(d.step(std::slice::from_ref(&pending)).is_empty());
        // The order ID comes back: the same order, now New.
        let numbered = order(Some(9001), Some(5), OrdStatus::New);
        assert!(d.step(std::slice::from_ref(&numbered)).is_empty());
        // And the key stays the order ID afterwards.
        let mut filled = numbered.clone();
        (filled.status, filled.cum_qty, filled.avg_px, filled.updated_us) = (OrdStatus::Filled, 300, px("1500.00"), 2);
        assert_eq!(kinds(&d.step(&[filled])), ["fill", "done"]);
        // An order with neither number cannot be followed.
        assert!(d.step(&[order(None, None, OrdStatus::New)]).is_empty());
    }
}
