//! What the character decided and what came of it: each decision with what was asked and what was
//! sent, her open positions as lots, and the lots that closed with their result. A sell fill of any
//! origin takes shares off her lots first-in first-out; the result becomes a parameter event.
//!
//! A lot keeps a reference level, the one tick under the value area of the last completed segment
//! when it opened ([`suggested_stop`](crate::character::rule::suggested_stop)). One R of the lot is
//! its entry minus that level. It measures her result for the parameters only: it is no order, and
//! nothing watches the price for it.
//!
//! `trades.json`:
//!
//! ```json
//! { "version": 1,
//!   "decisions": [ { "id": "20261208-3", "ts_us": 0, "turn": "event", "action": "buy", "symbol": "600519",
//!                    "qty_req": 200, "qty_sent": 200, "price_req": "market", "price_sent": null,
//!                    "rule": "R2", "confidence": 70, "client_ref": 12, "skipped": null, "say": "..." } ],
//!   "lots":   [ { "id": "L1", "symbol": "600519", "qty": 200, "remaining": 200, "entry_px": "1523.10",
//!                 "ref_level": "1505.00", "rule": "R2", "decision_id": "20261208-3",
//!                 "opened_us": 0, "opened_day": 20261208 } ],
//!   "closed": [ { "lot_id": "L1", "symbol": "600519", "qty": 200, "exit_px": "1560.00", "r": 1.9,
//!                 "pnl": "7380.00", "exit_kind": "manual", "by": "chan", "closed_us": 0 } ] }
//! ```
//!
//! Keys the file does not know are passed over.

use std::collections::BTreeSet;

use kunlun_client::Price;
use serde::{Deserialize, Serialize};

use super::clock::weekdays_between;
use super::view::Origin;
use crate::character::params::ParamEvent;
use crate::character::rule::{r_multiple, r_unit};

/// Version of the file.
const VERSION: u32 = 1;
/// Decisions kept in the file.
pub const DECISIONS_KEPT: usize = 500;
/// Closed lots kept in the file.
pub const CLOSED_KEPT: usize = 500;
/// A position sold by someone else within this many trading days of its opening surprises her.
pub const FRESH_DAYS: u32 = 2;
/// A watched symbol that pays off within this many trading days of being watched counts for her.
pub const WATCH_PAYOFF_DAYS: u32 = 5;

pub(crate) mod price_str {
    use std::str::FromStr;

    use kunlun_client::Price;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(p: &Price, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&p.to_string())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Price, D::Error> {
        let text = String::deserialize(d)?;
        Price::from_str(&text).map_err(|e| serde::de::Error::custom(format!("price {text:?}: {e:?}")))
    }
}

pub(crate) mod opt_price_str {
    use std::str::FromStr;

    use kunlun_client::Price;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(p: &Option<Price>, s: S) -> Result<S::Ok, S::Error> {
        match p {
            Some(p) => s.serialize_str(&p.to_string()),
            None => s.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Price>, D::Error> {
        let text = Option::<String>::deserialize(d)?;
        text.map(|t| Price::from_str(&t).map_err(|e| serde::de::Error::custom(format!("price {t:?}: {e:?}"))))
            .transpose()
    }
}

/// One decision of the character.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DecisionRecord {
    /// Its number
    pub id: String,
    /// When it was made (unix microseconds)
    pub ts_us: u64,
    /// The kind of round
    pub turn: String,
    /// The action's word
    pub action: String,
    /// The symbol
    pub symbol: Option<String>,
    /// Shares asked for
    pub qty_req: Option<u64>,
    /// Shares sent
    pub qty_sent: Option<u64>,
    /// The price asked for
    pub price_req: Option<String>,
    /// The price sent
    pub price_sent: Option<String>,
    /// The rule named
    pub rule: Option<String>,
    /// How sure she was
    pub confidence: Option<u8>,
    /// The `client_ref` of the request that was sent
    pub client_ref: Option<u32>,
    /// Why nothing was sent
    pub skipped: Option<String>,
    /// What she said
    pub say: String,
}

/// A position she opened.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Lot {
    /// Its number
    pub id: String,
    /// The symbol
    pub symbol: String,
    /// Shares bought in all
    pub qty: u64,
    /// Shares still held
    pub remaining: u64,
    /// The average price paid
    #[serde(with = "price_str")]
    pub entry_px: Price,
    /// The level one R is measured from, when the bars gave one at the opening
    #[serde(with = "opt_price_str", default)]
    pub ref_level: Option<Price>,
    /// The rule she named
    pub rule: Option<String>,
    /// The decision that opened it
    pub decision_id: Option<String>,
    /// When it was opened (unix microseconds)
    pub opened_us: u64,
    /// The day it was opened, `YYYYMMDD`
    pub opened_day: u32,
}

/// How a lot was closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExitKind {
    /// She sold; the words `stop` and `target` of a file read as this too
    #[serde(alias = "stop", alias = "target")]
    Manual,
    /// Someone else sold
    Other,
}

impl ExitKind {
    /// The word of the log and the messages.
    pub fn word(self) -> &'static str {
        match self {
            ExitKind::Manual => "manual",
            ExitKind::Other => "other",
        }
    }
}

/// A closed lot, or the closed part of one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Closed {
    /// The lot
    pub lot_id: String,
    /// The symbol
    pub symbol: String,
    /// Shares closed
    pub qty: u64,
    /// The price they sold at
    #[serde(with = "price_str")]
    pub exit_px: Price,
    /// The result in R, when the lot had a reference level below its entry
    pub r: Option<f64>,
    /// The result in money
    pub pnl: String,
    /// How it was closed
    pub exit_kind: ExitKind,
    /// Who sold
    pub by: String,
    /// When (unix microseconds)
    pub closed_us: u64,
}

/// The file's contents and what is kept beside it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Trades {
    decisions: Vec<DecisionRecord>,
    lots: Vec<Lot>,
    closed: Vec<Closed>,
    paid_off: BTreeSet<String>,
    next_decision: u32,
    next_lot: u32,
    dirty: bool,
}

#[derive(Serialize, Deserialize)]
struct TradesFile {
    version: u32,
    decisions: Vec<DecisionRecord>,
    lots: Vec<Lot>,
    closed: Vec<Closed>,
    #[serde(default)]
    paid_off: Vec<String>,
    #[serde(default)]
    next_decision: u32,
    #[serde(default)]
    next_lot: u32,
}

/// What a sale took off her lots.
#[derive(Debug, Clone, PartialEq)]
pub struct Consumption {
    /// The lots that closed, wholly or in part
    pub closed: Vec<Closed>,
    /// The parameter events they made, with the symbol they belong to
    pub events: Vec<(String, ParamEvent)>,
    /// Shares of the sale beyond her lots: they were not hers
    pub beyond: u64,
}

/// `value` of `scale` decimals as money with two decimals.
pub fn money_text(value: i128, scale: u8) -> String {
    let f = 10i128.pow(u32::from(scale.saturating_sub(2)));
    let cents = if scale <= 2 {
        value * 10i128.pow(u32::from(2 - scale))
    } else {
        // Half away from zero.
        let half = f / 2;
        if value >= 0 {
            (value + half) / f
        } else {
            (value - half) / f
        }
    };
    let sign = if cents < 0 { "-" } else { "" };
    let abs = cents.abs();
    format!("{sign}{}.{:02}", abs / 100, abs % 100)
}

/// `a` and `b` at the larger of their scales.
fn aligned(a: Price, b: Price) -> (i128, i128, u8) {
    let scale = a.scale.max(b.scale);
    let up = |p: Price| i128::from(p.mantissa) * 10i128.pow(u32::from(scale - p.scale));
    (up(a), up(b), scale)
}

impl Trades {
    /// The next number of a decision made at `now_us`.
    pub fn next_decision_id(&mut self, day: u32) -> String {
        self.next_decision += 1;
        self.dirty = true;
        format!("{day}-{}", self.next_decision)
    }

    /// Keeps a decision.
    pub fn record_decision(&mut self, record: DecisionRecord) {
        self.decisions.push(record);
        if self.decisions.len() > DECISIONS_KEPT {
            self.decisions.remove(0);
        }
        self.dirty = true;
    }

    /// The decisions, oldest first.
    pub fn decisions(&self) -> &[DecisionRecord] {
        &self.decisions
    }

    /// The lots that are open.
    pub fn lots(&self) -> &[Lot] {
        &self.lots
    }

    /// The closed lots, oldest first.
    pub fn closed(&self) -> &[Closed] {
        &self.closed
    }

    /// Shares of `symbol` that are still hers.
    pub fn lots_remaining(&self, symbol: &str) -> u64 {
        self.lots
            .iter()
            .filter(|l| l.symbol == symbol)
            .map(|l| l.remaining)
            .sum()
    }

    /// Takes a buy fill of hers into the lot of `symbol`: opens one, or adds to the open one at the
    /// average price. The rule is that of her last decision to buy it; `ref_level` is the level one R
    /// of a new lot is measured from, and a lot that has none takes it.
    pub fn on_buy_fill(
        &mut self,
        symbol: &str,
        qty: u64,
        price: Price,
        ref_level: Option<Price>,
        now_us: u64,
        day: u32,
    ) {
        if qty == 0 {
            return;
        }
        let from = self
            .decisions
            .iter()
            .rev()
            .find(|d| d.action == "buy" && d.symbol.as_deref() == Some(symbol))
            .cloned();
        if let Some(lot) = self.lots.iter_mut().find(|l| l.symbol == symbol && l.remaining > 0) {
            let (old, new, scale) = aligned(lot.entry_px, price);
            let total = old * i128::from(lot.remaining) + new * i128::from(qty);
            let n = i128::from(lot.remaining + qty);
            let mantissa = (total + n / 2) / n;
            if let Some(avg) = i64::try_from(mantissa).ok().and_then(|m| Price::new(m, scale)) {
                lot.entry_px = avg;
            }
            lot.qty += qty;
            lot.remaining += qty;
            lot.ref_level = lot.ref_level.or(ref_level);
        } else {
            self.next_lot += 1;
            self.lots.push(Lot {
                id: format!("L{}", self.next_lot),
                symbol: symbol.to_string(),
                qty,
                remaining: qty,
                entry_px: price,
                ref_level,
                rule: from.as_ref().and_then(|d| d.rule.clone()),
                decision_id: from.map(|d| d.id),
                opened_us: now_us,
                opened_day: day,
            });
        }
        self.dirty = true;
    }

    /// Takes a sale of `qty` shares of `symbol` at `price` off her lots, first in first out. `by` is
    /// who sold and `kind` how; `day` is today (`YYYYMMDD`). `watch_added_day` is the day the symbol
    /// was put on the watch list, when it is on it.
    #[allow(clippy::too_many_arguments)]
    pub fn consume(
        &mut self,
        symbol: &str,
        qty: u64,
        price: Price,
        by: Origin,
        kind: ExitKind,
        now_us: u64,
        day: u32,
        watch_added_day: Option<u32>,
    ) -> Consumption {
        let mut left = qty;
        let mut closed = Vec::new();
        let mut events = Vec::new();
        for lot in self.lots.iter_mut().filter(|l| l.symbol == symbol && l.remaining > 0) {
            if left == 0 {
                break;
            }
            let take = left.min(lot.remaining);
            left -= take;
            lot.remaining -= take;
            let (exit, entry, scale) = aligned(price, lot.entry_px);
            let pnl = (exit - entry) * i128::from(take);
            let r = r_unit(lot.entry_px, lot.ref_level).map(|r| r_multiple(lot.entry_px, price, r));
            let by_word = match by {
                Origin::Chan => "chan",
                Origin::Player => "player",
                Origin::Other => "other",
            };
            closed.push(Closed {
                lot_id: lot.id.clone(),
                symbol: symbol.to_string(),
                qty: take,
                exit_px: price,
                r,
                pnl: money_text(pnl, scale),
                exit_kind: kind,
                by: by_word.to_string(),
                closed_us: now_us,
            });
            let event = if by == Origin::Chan {
                let profit = r.map_or(pnl >= 0, |r| r >= 0.0);
                if profit {
                    Some(ParamEvent::ProfitExit {
                        r: r.unwrap_or(0.0).max(0.0) as f32,
                    })
                } else {
                    Some(ParamEvent::StopOut)
                }
            } else if weekdays_between(lot.opened_day, day) <= FRESH_DAYS {
                Some(ParamEvent::PositionSoldByOther)
            } else {
                None
            };
            if let Some(event) = event {
                events.push((symbol.to_string(), event));
            }
            if matches!(event, Some(ParamEvent::ProfitExit { .. }))
                && watch_added_day.is_some_and(|d| weekdays_between(d, day) <= WATCH_PAYOFF_DAYS)
                && self.paid_off.insert(symbol.to_string())
            {
                events.push((symbol.to_string(), ParamEvent::WatchPaidOff));
            }
        }
        self.lots.retain(|l| l.remaining > 0);
        self.closed.extend(closed.iter().cloned());
        if self.closed.len() > CLOSED_KEPT {
            let extra = self.closed.len() - CLOSED_KEPT;
            self.closed.drain(..extra);
        }
        self.dirty = true;
        Consumption {
            closed,
            events,
            beyond: left,
        }
    }

    /// Forgets everything.
    pub fn clear(&mut self) {
        *self = Trades::default();
    }

    /// Whether the record changed since it was saved.
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Notes that the record was saved.
    pub fn mark_saved(&mut self) {
        self.dirty = false;
    }

    /// The text of the file.
    pub fn to_json(&self) -> String {
        let file = TradesFile {
            version: VERSION,
            decisions: self.decisions.clone(),
            lots: self.lots.clone(),
            closed: self.closed.clone(),
            paid_off: self.paid_off.iter().cloned().collect(),
            next_decision: self.next_decision,
            next_lot: self.next_lot,
        };
        let mut text = serde_json::to_string_pretty(&file).unwrap_or_default();
        text.push('\n');
        text
    }

    /// The record of the text of the file.
    pub fn from_json(text: &str) -> Result<Self, String> {
        let file: TradesFile = serde_json::from_str(text).map_err(|e| e.to_string())?;
        if file.version != VERSION {
            return Err(format!("version {} is not {VERSION}", file.version));
        }
        Ok(Trades {
            decisions: file.decisions,
            lots: file.lots,
            closed: file.closed,
            paid_off: file.paid_off.into_iter().collect(),
            next_decision: file.next_decision,
            next_lot: file.next_lot,
            dirty: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T0: u64 = 1_800_000_000_000_000;
    const DAY: u32 = 20_261_209;

    fn px(text: &str) -> Price {
        text.parse().unwrap()
    }

    fn buy_decision(trades: &mut Trades, symbol: &str) -> String {
        let id = trades.next_decision_id(DAY);
        trades.record_decision(DecisionRecord {
            id: id.clone(),
            ts_us: T0,
            turn: "event".to_string(),
            action: "buy".to_string(),
            symbol: Some(symbol.to_string()),
            qty_req: Some(200),
            qty_sent: Some(200),
            price_req: Some("market".to_string()),
            price_sent: None,
            rule: Some("R2".to_string()),
            confidence: Some(70),
            client_ref: Some(12),
            skipped: None,
            say: "好耶".to_string(),
        });
        id
    }

    #[test]
    fn trades_lots_are_consumed_fifo_by_any_origin_and_produce_param_events() {
        let mut t = Trades::default();
        let id = buy_decision(&mut t, "600519");
        t.on_buy_fill("600519", 200, px("1523.10"), Some(px("1505.00")), T0, DAY);
        t.on_buy_fill("600519", 100, px("1526.10"), Some(px("1510.00")), T0 + 1, DAY);
        assert_eq!(t.lots().len(), 1);
        let lot = &t.lots()[0];
        assert_eq!((lot.qty, lot.remaining, lot.entry_px), (300, 300, px("1524.10")));
        assert_eq!(
            (lot.ref_level, lot.rule.as_deref(), lot.decision_id.as_deref()),
            (Some(px("1505.00")), Some("R2"), Some(id.as_str())),
            "the level of the opening stays"
        );
        assert_eq!(t.lots_remaining("600519"), 300);

        // She sells 200 at 1560: a profit of (1560 - 1524.10) / 19.10 R.
        let c = t.consume(
            "600519",
            200,
            px("1560.00"),
            Origin::Chan,
            ExitKind::Manual,
            T0 + 2,
            DAY,
            None,
        );
        assert_eq!(c.beyond, 0);
        assert_eq!(c.closed.len(), 1);
        assert_eq!(
            (c.closed[0].qty, c.closed[0].pnl.as_str(), c.closed[0].by.as_str()),
            (200, "7180.00", "chan")
        );
        let r = c.closed[0].r.unwrap();
        assert!((r - 35.9 / 19.1).abs() < 1e-6, "{r}");
        assert!(matches!(c.events.as_slice(), [(_, ParamEvent::ProfitExit { r })] if *r > 1.8));
        assert_eq!(t.lots_remaining("600519"), 100);

        // The player sells the other 100 and 50 more that were never hers: a fresh position sold by
        // someone else surprises her, the 50 beyond are the player's.
        let c = t.consume(
            "600519",
            150,
            px("1500.00"),
            Origin::Player,
            ExitKind::Other,
            T0 + 3,
            DAY,
            None,
        );
        assert_eq!(c.beyond, 50);
        assert_eq!(c.closed[0].pnl, "-2410.00");
        assert_eq!(c.events, vec![("600519".to_string(), ParamEvent::PositionSoldByOther)]);
        assert!(t.lots().is_empty());
        assert_eq!(t.closed().len(), 2);

        // A loss she sold herself is a loss event; without a reference level it is judged by the
        // money.
        t.on_buy_fill("000001", 500, px("11.50"), None, T0, DAY);
        let c = t.consume(
            "000001",
            500,
            px("11.20"),
            Origin::Chan,
            ExitKind::Manual,
            T0 + 4,
            DAY,
            None,
        );
        assert_eq!(c.closed[0].r, None);
        assert_eq!(c.closed[0].pnl, "-150.00");
        assert_eq!(c.events, vec![("000001".to_string(), ParamEvent::StopOut)]);
        t.on_buy_fill("000001", 100, px("11.50"), None, T0, DAY);
        let c = t.consume(
            "000001",
            100,
            px("11.50"),
            Origin::Chan,
            ExitKind::Manual,
            T0 + 5,
            DAY,
            None,
        );
        assert!(matches!(c.events.as_slice(), [(_, ParamEvent::ProfitExit { r })] if *r == 0.0));
    }

    #[test]
    fn a_position_sold_by_someone_else_long_after_opening_is_no_surprise_and_a_watch_pays_off_once() {
        let mut t = Trades::default();
        t.on_buy_fill("600036", 100, px("30.00"), None, T0, 20_261_201);
        // Opened more than two trading days ago.
        let c = t.consume(
            "600036",
            100,
            px("31.00"),
            Origin::Other,
            ExitKind::Other,
            T0,
            DAY,
            None,
        );
        assert!(c.events.is_empty());
        // A profitable exit of a symbol watched three days ago: the watch paid off, once.
        t.on_buy_fill("300750", 100, px("200.00"), None, T0, DAY);
        let c = t.consume(
            "300750",
            100,
            px("210.00"),
            Origin::Chan,
            ExitKind::Manual,
            T0,
            DAY,
            Some(20_261_207),
        );
        let kinds: Vec<_> = c.events.iter().map(|(_, e)| *e).collect();
        assert!(
            matches!(
                kinds.as_slice(),
                [ParamEvent::ProfitExit { .. }, ParamEvent::WatchPaidOff]
            ),
            "{kinds:?}"
        );
        t.on_buy_fill("300750", 100, px("200.00"), None, T0, DAY);
        let c = t.consume(
            "300750",
            100,
            px("210.00"),
            Origin::Chan,
            ExitKind::Manual,
            T0,
            DAY,
            Some(20_261_207),
        );
        assert!(!c.events.iter().any(|(_, e)| *e == ParamEvent::WatchPaidOff));
        // A symbol watched long ago does not count.
        t.on_buy_fill("002415", 100, px("30.00"), None, T0, DAY);
        let c = t.consume(
            "002415",
            100,
            px("33.00"),
            Origin::Chan,
            ExitKind::Manual,
            T0,
            DAY,
            Some(20_261_101),
        );
        assert!(!c.events.iter().any(|(_, e)| *e == ParamEvent::WatchPaidOff));
    }

    #[test]
    fn trades_json_round_trips() {
        let mut t = Trades::default();
        buy_decision(&mut t, "600519");
        t.on_buy_fill("600519", 200, px("1523.10"), Some(px("1505.00")), T0, DAY);
        t.consume(
            "600519",
            100,
            px("1560.00"),
            Origin::Chan,
            ExitKind::Manual,
            T0 + 1,
            DAY,
            Some(DAY),
        );
        let text = t.to_json();
        assert!(
            text.contains("\"entry_px\": \"1523.10\"")
                && text.contains("\"ref_level\": \"1505.00\"")
                && text.contains("\"exit_kind\": \"manual\""),
            "{text}"
        );
        assert!(!text.contains("\"stop\"") && !text.contains("\"target\""), "{text}");
        let back = Trades::from_json(&text).unwrap();
        assert_eq!(back.lots(), t.lots());
        assert_eq!(back.closed(), t.closed());
        assert_eq!(back.decisions(), t.decisions());
        assert!(!back.is_dirty());
        // The numbers go on where they were.
        let mut back = back;
        assert_eq!(back.next_decision_id(DAY), format!("{DAY}-2"));
        assert!(Trades::from_json("nope").is_err());
        assert!(Trades::from_json("{\"version\":9,\"decisions\":[],\"lots\":[],\"closed\":[]}").is_err());
    }

    #[test]
    fn a_file_with_stops_and_targets_in_it_still_reads() {
        let text = r#"{ "version": 1,
            "decisions": [ { "id": "20261208-3", "ts_us": 0, "turn": "event", "action": "buy", "symbol": "600519",
                             "qty_req": 200, "qty_sent": 200, "price_req": "market", "price_sent": null,
                             "stop": "1505.00", "target": "1560.00", "rule": "R2", "confidence": 70,
                             "client_ref": 12, "skipped": null, "say": "" } ],
            "lots": [ { "id": "L1", "symbol": "600519", "qty": 200, "remaining": 100, "entry_px": "1523.10",
                        "stop": "1505.00", "target": "1560.00", "rule": "R2", "decision_id": "20261208-3",
                        "opened_us": 0, "opened_day": 20261208 } ],
            "closed": [ { "lot_id": "L1", "symbol": "600519", "qty": 50, "exit_px": "1560.00", "r": 1.9,
                          "pnl": "1795.00", "exit_kind": "target", "by": "chan", "closed_us": 0 },
                        { "lot_id": "L1", "symbol": "600519", "qty": 50, "exit_px": "1500.00", "r": -1.2,
                          "pnl": "-1155.00", "exit_kind": "stop", "by": "chan", "closed_us": 0 } ] }"#;
        let t = Trades::from_json(text).unwrap();
        assert_eq!(t.decisions()[0].rule.as_deref(), Some("R2"));
        assert_eq!((t.lots()[0].remaining, t.lots()[0].ref_level), (100, None));
        assert!(t.closed().iter().all(|c| c.exit_kind == ExitKind::Manual));
    }

    #[test]
    fn money_is_written_with_two_decimals() {
        assert_eq!(money_text(718_000, 2), "7180.00");
        assert_eq!(money_text(-15, 2), "-0.15");
        assert_eq!(money_text(12_345, 3), "12.35");
        assert_eq!(money_text(-12_345, 3), "-12.35");
        assert_eq!(money_text(7, 0), "7.00");
    }

    #[test]
    fn the_file_keeps_the_last_five_hundred_decisions() {
        let mut t = Trades::default();
        for n in 0..(DECISIONS_KEPT + 5) {
            buy_decision(&mut t, "600519");
            let _ = n;
        }
        assert_eq!(t.decisions().len(), DECISIONS_KEPT);
        assert_eq!(t.decisions()[0].id, format!("{DAY}-6"));
    }
}
