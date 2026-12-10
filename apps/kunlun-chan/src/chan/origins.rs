//! Who sent each order: the program, the player in this window, or another terminal of the account.
//!
//! The trading App knows an order's `client_ref` only when the order was sent from this window, so
//! an order that carries one is the program's when it was recorded as such ([`Origins::record_sent`])
//! and the player's otherwise; an order without one came from another terminal, unless an earlier
//! run saw it get its order ID: those marks are kept in `origins.json` and found again by order ID.
//!
//! ```json
//! { "version": 1,
//!   "orders": [ { "order_id": 9001, "origin": "chan", "day": <YYYYMMDD> },
//!               { "order_id": 9002, "origin": "player", "day": <YYYYMMDD> } ] }
//! ```
//!
//! An order the program sent and that was not yet numbered when the window closed comes back from
//! the server without a `client_ref`, so it reads as another terminal's.

use std::collections::BTreeMap;

use kunlun_trading_app::model::chart::day_date;
use serde::{Deserialize, Serialize};

use super::view::Origin;

/// Version of the file.
const VERSION: u32 = 1;
/// Marks older than this many calendar days are dropped.
pub const KEEP_DAYS: i64 = 7;

/// An order's mark: who sent it and on which day.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OriginRec {
    /// Who sent it
    pub origin: Origin,
    /// The day it was sent (`YYYYMMDD`)
    pub day: u32,
}

/// The marks of the orders seen.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Origins {
    /// Orders with an ID
    by_order: BTreeMap<u64, OriginRec>,
    /// Orders sent from this window whose ID has not come back, by `client_ref`
    pending: BTreeMap<u32, OriginRec>,
    /// A mark was added or dropped since the file was written
    dirty: bool,
}

/// The file's contents.
#[derive(Serialize, Deserialize)]
struct OriginsFile {
    version: u32,
    orders: Vec<OrderMark>,
}

/// One mark in the file.
#[derive(Serialize, Deserialize)]
struct OrderMark {
    order_id: u64,
    origin: String,
    day: u32,
}

fn name_of(origin: Origin) -> Option<&'static str> {
    match origin {
        Origin::Chan => Some("chan"),
        Origin::Player => Some("player"),
        Origin::Other => None,
    }
}

fn origin_named(name: &str) -> Option<Origin> {
    match name {
        "chan" => Some(Origin::Chan),
        "player" => Some(Origin::Player),
        _ => None,
    }
}

/// Calendar days from `from` to `to` (`YYYYMMDD` each); `None` when either is not a date.
fn days_between(from: u32, to: u32) -> Option<i64> {
    Some((day_date(to)? - day_date(from)?).num_days())
}

impl Origins {
    /// The program, or the window of the player, sent the order of `client_ref` on `day`.
    pub fn record_sent(&mut self, client_ref: u32, origin: Origin, day: u32) {
        self.pending.insert(client_ref, OriginRec { origin, day });
    }

    /// Gives the marks of the orders sent from this window their order IDs: for every order of
    /// this frame as `(order_id, client_ref)`, the mark recorded under its `client_ref` moves to its
    /// order ID, and an order with a `client_ref` nobody recorded was sent by the player in this
    /// window and is marked so on `day`.
    pub fn resolve(&mut self, orders: impl IntoIterator<Item = (Option<u64>, Option<u32>)>, day: u32) {
        for (order_id, client_ref) in orders {
            let (Some(order_id), Some(client_ref)) = (order_id, client_ref) else {
                continue;
            };
            if self.by_order.contains_key(&order_id) {
                self.pending.remove(&client_ref);
                continue;
            }
            let rec = self.pending.remove(&client_ref).unwrap_or(OriginRec {
                origin: Origin::Player,
                day,
            });
            self.by_order.insert(order_id, rec);
            self.dirty = true;
        }
    }

    /// Who sent the order with `order_id` and `client_ref`.
    pub fn origin_of(&self, order_id: Option<u64>, client_ref: Option<u32>) -> Origin {
        if let Some(rec) = order_id.and_then(|id| self.by_order.get(&id)) {
            return rec.origin;
        }
        match client_ref {
            Some(r) => self.pending.get(&r).map_or(Origin::Player, |rec| rec.origin),
            None => Origin::Other,
        }
    }

    /// Drops the marks older than [`KEEP_DAYS`] days before `today`, and what is still waiting for
    /// an order ID from an earlier day; returns whether the marks to keep changed.
    pub fn prune(&mut self, today: u32) -> bool {
        let old = |rec: &OriginRec, keep: i64| days_between(rec.day, today).is_some_and(|d| d > keep);
        let before = self.by_order.len();
        self.by_order.retain(|_, rec| !old(rec, KEEP_DAYS));
        self.pending.retain(|_, rec| !old(rec, 1));
        let changed = self.by_order.len() != before;
        self.dirty |= changed;
        changed
    }

    /// Forgets everything (another account logs in).
    pub fn clear(&mut self) {
        *self = Origins::default();
    }

    /// Whether the marks changed since [`Origins::mark_saved`].
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// The file was written.
    pub fn mark_saved(&mut self) {
        self.dirty = false;
    }

    /// Number of orders marked.
    pub fn len(&self) -> usize {
        self.by_order.len()
    }

    /// Whether no order is marked.
    pub fn is_empty(&self) -> bool {
        self.by_order.is_empty()
    }

    /// The file's text.
    pub fn to_json(&self) -> String {
        let orders = self
            .by_order
            .iter()
            .filter_map(|(id, rec)| {
                Some(OrderMark {
                    order_id: *id,
                    origin: name_of(rec.origin)?.to_string(),
                    day: rec.day,
                })
            })
            .collect();
        let mut text = serde_json::to_string_pretty(&OriginsFile {
            version: VERSION,
            orders,
        })
        .unwrap_or_default();
        text.push('\n');
        text
    }

    /// The marks of a file's text; an error names what is wrong with it. A mark that names no
    /// origin of the program or the player is left out.
    pub fn from_json(text: &str) -> Result<Self, String> {
        let file: OriginsFile = serde_json::from_str(text).map_err(|e| e.to_string())?;
        if file.version != VERSION {
            return Err(format!("version {} is not {VERSION}", file.version));
        }
        let by_order = file
            .orders
            .into_iter()
            .filter_map(|m| {
                let origin = origin_named(&m.origin)?;
                Some((m.order_id, OriginRec { origin, day: m.day }))
            })
            .collect();
        Ok(Origins {
            by_order,
            pending: BTreeMap::new(),
            dirty: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: u32 = 20_261_208;

    #[test]
    fn origins_resolve_a_pending_client_ref_to_its_order_id() {
        let mut o = Origins::default();
        o.record_sent(7, Origin::Chan, DAY);
        // Sent, not numbered yet: the mark waits under the client_ref.
        assert_eq!(o.origin_of(None, Some(7)), Origin::Chan);
        o.resolve([(None, Some(7))], DAY);
        assert!(o.is_empty() && !o.is_dirty());
        // Numbered: the mark moves to the order ID and is kept for the file.
        o.resolve([(Some(9001), Some(7))], DAY);
        assert_eq!(o.len(), 1);
        assert!(o.is_dirty());
        assert_eq!(o.origin_of(Some(9001), Some(7)), Origin::Chan);
        assert_eq!(o.origin_of(Some(9001), None), Origin::Chan);
        // The client_ref is free again: another order that carries it is not the program's.
        assert_eq!(o.origin_of(Some(9002), Some(7)), Origin::Player);
    }

    #[test]
    fn origins_mark_an_unrecorded_client_ref_as_the_player() {
        let mut o = Origins::default();
        assert_eq!(o.origin_of(None, Some(3)), Origin::Player);
        o.resolve([(Some(9002), Some(3))], DAY);
        assert_eq!(o.origin_of(Some(9002), None), Origin::Player);
        assert!(o.is_dirty());
    }

    #[test]
    fn origins_mark_an_order_from_another_terminal_as_other() {
        let mut o = Origins::default();
        o.resolve([(Some(9003), None), (None, None)], DAY);
        assert_eq!(o.origin_of(Some(9003), None), Origin::Other);
        assert_eq!(o.origin_of(None, None), Origin::Other);
        assert!(o.is_empty() && !o.is_dirty());
    }

    #[test]
    fn origins_survive_a_restart_through_the_json_file() {
        let mut o = Origins::default();
        o.record_sent(1, Origin::Chan, DAY);
        o.resolve([(Some(9001), Some(1)), (Some(9002), Some(2))], DAY);
        let text = o.to_json();
        assert!(
            text.contains("\"version\": 1") && text.contains("\"origin\": \"chan\""),
            "{text}"
        );
        let back = Origins::from_json(&text).unwrap();
        // After a restart the orders come back without a client_ref.
        assert_eq!(back.origin_of(Some(9001), None), Origin::Chan);
        assert_eq!(back.origin_of(Some(9002), None), Origin::Player);
        assert_eq!(back.origin_of(Some(9003), None), Origin::Other);
        assert!(!back.is_dirty());
        assert_eq!(back.to_json(), text);
        // A file of another version, or of no JSON, is refused; a mark of an unknown origin is skipped.
        assert!(Origins::from_json("{\"version\":2,\"orders\":[]}").is_err());
        assert!(Origins::from_json("not json").is_err());
        let odd = "{\"version\":1,\"orders\":[{\"order_id\":5,\"origin\":\"x\",\"day\":20261208}]}";
        assert!(Origins::from_json(odd).unwrap().is_empty());
    }

    #[test]
    fn origins_forget_records_older_than_five_days() {
        let mut o = Origins::default();
        o.resolve([(Some(1), Some(1))], 20_261_130);
        o.resolve([(Some(2), Some(2))], 20_261_201);
        o.resolve([(Some(3), Some(3))], DAY);
        o.mark_saved();
        // Seven days back from the day keeps the mark of exactly that age and drops the older one.
        assert!(o.prune(DAY));
        assert!(o.is_dirty());
        assert_eq!(o.len(), 2);
        assert_eq!(o.origin_of(Some(1), None), Origin::Other);
        assert_eq!(o.origin_of(Some(2), None), Origin::Player);
        o.mark_saved();
        assert!(!o.prune(DAY));
        assert!(!o.is_dirty());
        // A request that never got its order ID is dropped on a later day, not on its own.
        o.record_sent(9, Origin::Chan, 20_261_206);
        o.record_sent(10, Origin::Chan, 20_261_207);
        o.prune(DAY);
        assert_eq!(o.origin_of(None, Some(9)), Origin::Player);
        assert_eq!(o.origin_of(None, Some(10)), Origin::Chan);
        o.clear();
        assert!(o.is_empty());
    }
}
