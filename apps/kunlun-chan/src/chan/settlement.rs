//! The day's settlement: what the account made today, told apart by who made it.
//!
//! For each symbol, with `pc` the previous close, `c` the close (the latest price after it), `q_open`
//! the shares at the start of the day and the day's fills at their prices `px`:
//!
//! ```text
//! day's PnL = q_open × (c − pc)             → the position carried over the night
//!           + Σ buys  qty × (c − px)        → the origin of each buy order
//!           + Σ sells qty × (px − c)        → the origin of each sell order
//! ```
//!
//! The four parts add up to the day's change in the position's value plus what the trades paid in
//! and out (`q_close × c − q_open × pc − Σ buys × px + Σ sells × px`), exactly, in the amount's own
//! fixed-point units. Fees are not in it. A symbol with a fill or a position and no price to
//! measure it by is left out and named.
//!
//! The fills are the day's orders as the account lists them (the filled shares at the average
//! price), so a program started in the middle of the day settles the whole day.

use std::collections::{BTreeMap, BTreeSet};

use kunlun_client::{Amount, Price, Side};
use kunlun_trading_app::model::money::grouped;
use kunlun_trading_app::model::positions::shanghai_day;

use super::tags::Tag;
use super::trades::Trades;
use super::view::{AccountView, OpenHolding, Origin};
use crate::character::params::Params;
use crate::i18n::ZH;

/// The heading of the settlement in the day's journal; a journal that holds it was settled.
pub const JOURNAL_MARK: &str = "## 今日结算";
/// The rules that say a buy followed her own method.
const RULES: [&str; 3] = ["R1", "R2", "R3"];

/// What the filled part of one order did.
#[derive(Debug, Clone, PartialEq)]
pub struct DayFill {
    /// The symbol
    pub symbol: String,
    /// The side
    pub side: Side,
    /// Who sent the order
    pub origin: Origin,
    /// Shares filled
    pub qty: u64,
    /// The average price of the fills
    pub px: Price,
}

/// The prices a symbol is measured by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DayClose {
    /// The previous close, when known
    pub prev: Option<Price>,
    /// The close, or the latest price
    pub last: Price,
}

/// The filled part of each order of the day in `view`.
pub fn fills_of(view: &AccountView) -> Vec<DayFill> {
    view.orders
        .iter()
        .filter(|o| o.cum_qty > 0)
        .filter_map(|o| {
            Some(DayFill {
                symbol: o.symbol.clone(),
                side: o.side,
                origin: o.origin,
                qty: o.cum_qty,
                px: o.avg_px?,
            })
        })
        .collect()
}

/// The prices of the symbols of `view`: the holdings first, then the positions of the day's start.
pub fn closes_of(view: &AccountView) -> BTreeMap<String, DayClose> {
    let mut out: BTreeMap<String, DayClose> = BTreeMap::new();
    for o in &view.day_start {
        if let Some(last) = o.last {
            out.insert(
                o.symbol.clone(),
                DayClose {
                    prev: o.prev_close,
                    last,
                },
            );
        }
    }
    for h in &view.holdings {
        if let Some(last) = h.last {
            let prev = h.prev_close.or_else(|| out.get(&h.symbol).and_then(|c| c.prev));
            out.insert(h.symbol.clone(), DayClose { prev, last });
        }
    }
    out
}

/// The day's PnL in the four parts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Buckets {
    /// The sum of the parts
    pub total: Amount,
    /// Made by her orders
    pub chan: Amount,
    /// Made by the player's orders
    pub player: Amount,
    /// Made by the orders of other terminals
    pub other: Amount,
    /// Made by the positions carried over the night
    pub carry: Amount,
    /// Symbols that could not be measured
    pub unpriced: Vec<String>,
}

/// `qty` shares at `price` as raw amount units.
fn raw(price: Price, qty: u64) -> i128 {
    Amount::per_unit(&price).0 * i128::from(qty)
}

/// The day's PnL of `fills` and of the positions `open`, measured by `closes`.
pub fn buckets(fills: &[DayFill], open: &[OpenHolding], closes: &dyn Fn(&str) -> Option<DayClose>) -> Buckets {
    let symbols: BTreeSet<&str> = fills
        .iter()
        .map(|f| f.symbol.as_str())
        .chain(open.iter().map(|o| o.symbol.as_str()))
        .collect();
    let mut out = Buckets::default();
    for symbol in symbols {
        let held = open.iter().find(|o| o.symbol == symbol).map_or(0, |o| o.q_open);
        let Some(close) = closes(symbol) else {
            out.unpriced.push(symbol.to_string());
            continue;
        };
        let prev = open
            .iter()
            .find(|o| o.symbol == symbol)
            .and_then(|o| o.prev_close)
            .or(close.prev);
        if held != 0 && prev.is_none() {
            out.unpriced.push(symbol.to_string());
            continue;
        }
        if let Some(prev) = prev.filter(|_| held != 0) {
            let carry = (Amount::per_unit(&close.last).0 - Amount::per_unit(&prev).0) * i128::from(held);
            out.carry.0 += carry;
        }
        for f in fills.iter().filter(|f| f.symbol == symbol) {
            let part = match f.side {
                Side::Buy => raw(close.last, f.qty) - raw(f.px, f.qty),
                Side::Sell => raw(f.px, f.qty) - raw(close.last, f.qty),
            };
            match f.origin {
                Origin::Chan => out.chan.0 += part,
                Origin::Player => out.player.0 += part,
                Origin::Other => out.other.0 += part,
            }
        }
    }
    out.total = Amount(out.chan.0 + out.player.0 + out.other.0 + out.carry.0);
    out
}

/// How the four parameters shown on the card stood.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ParamsView {
    /// Trust
    pub trust: f32,
    /// Confidence
    pub confidence: f32,
    /// Calm
    pub calm: f32,
    /// Fatigue
    pub fatigue: f32,
}

impl ParamsView {
    /// The values of `p`.
    pub fn of(p: &Params) -> Self {
        ParamsView {
            trust: p.trust,
            confidence: p.confidence,
            calm: p.calm,
            fatigue: p.fatigue,
        }
    }
}

/// The settlement of one day.
#[derive(Debug, Clone, PartialEq)]
pub struct DaySettlement {
    /// The day, `YYYYMMDD`
    pub day: u32,
    /// The whole day's PnL
    pub total: Amount,
    /// Made by her orders
    pub chan: Amount,
    /// Made by the player's orders
    pub player: Amount,
    /// Made by the orders of other terminals
    pub other: Amount,
    /// Made by the positions carried over the night
    pub carry: Amount,
    /// Her orders that were filled
    pub chan_trades: u32,
    /// The share of her lots closed today that made money
    pub chan_win_rate: Option<f32>,
    /// The share of her buys today that named one of her rules
    pub rule_adherence: Option<f32>,
    /// Symbols she put on the watch list that paid off today
    pub watch_hits: u32,
    /// Her parameters at the start of the day
    pub params_before: ParamsView,
    /// Her parameters at the settlement
    pub params_after: ParamsView,
    /// How the player traded, tag by tag
    pub tags: BTreeMap<Tag, u32>,
    /// Symbols left out for want of a price
    pub unpriced: Vec<String>,
}

/// What a settlement is made of.
pub struct SettleIn<'a> {
    /// The day, `YYYYMMDD`
    pub day: u32,
    /// The day's fills
    pub fills: &'a [DayFill],
    /// The positions of the day's start
    pub open: &'a [OpenHolding],
    /// The prices of the symbols
    pub closes: &'a dyn Fn(&str) -> Option<DayClose>,
    /// Her decisions and closed lots
    pub trades: &'a Trades,
    /// The player's tags today
    pub tags: &'a BTreeMap<Tag, u32>,
    /// Her watch-list hits today
    pub watch_hits: u32,
    /// Her parameters at the start of the day and at the settlement
    pub params: (ParamsView, ParamsView),
}

/// The sign of a money text: `1`, `0` or `-1`.
fn sign_of(text: &str) -> i8 {
    let text = text.trim();
    if text.starts_with('-') {
        -1
    } else if text.chars().any(|c| c.is_ascii_digit() && c != '0') {
        1
    } else {
        0
    }
}

/// The share `part / whole` as a number, `None` for an empty whole.
fn share(part: usize, whole: usize) -> Option<f32> {
    (whole > 0).then(|| part as f32 / whole as f32)
}

/// The settlement of the day `inp.day`.
pub fn settle(inp: &SettleIn<'_>) -> DaySettlement {
    let b = buckets(inp.fills, inp.open, inp.closes);
    let today = |us: u64| shanghai_day(us) == Some(inp.day);
    let closed: Vec<_> = inp.trades.closed().iter().filter(|c| today(c.closed_us)).collect();
    let wins = closed.iter().filter(|c| sign_of(&c.pnl) > 0).count();
    let buys: Vec<_> = inp
        .trades
        .decisions()
        .iter()
        .filter(|d| today(d.ts_us) && d.action == "buy" && d.skipped.is_none())
        .collect();
    let by_rule = buys
        .iter()
        .filter(|d| d.rule.as_deref().is_some_and(|r| RULES.contains(&r)))
        .count();
    DaySettlement {
        day: inp.day,
        total: b.total,
        chan: b.chan,
        player: b.player,
        other: b.other,
        carry: b.carry,
        chan_trades: u32::try_from(inp.fills.iter().filter(|f| f.origin == Origin::Chan).count()).unwrap_or(u32::MAX),
        chan_win_rate: share(wins, closed.len()),
        rule_adherence: share(by_rule, buys.len()),
        watch_hits: inp.watch_hits,
        params_before: inp.params.0,
        params_after: inp.params.1,
        tags: inp.tags.clone(),
        unpriced: b.unpriced,
    }
}

/// `+1,234.56` for a gain, `-12.00` for a loss, `0.00` for nothing.
pub fn signed(a: Amount) -> String {
    let text = grouped(a);
    if a.0 > 0 && !text.starts_with('-') && text != "0.00" {
        format!("+{text}")
    } else {
        text
    }
}

/// `63%` of a share.
fn percent(share: Option<f32>) -> String {
    share.map_or_else(|| "—".to_string(), |s| format!("{:.0}%", s * 100.0))
}

/// A parameter's change as `50 → 52`.
fn change(before: f32, after: f32) -> String {
    format!("{:.0} → {:.0}", before, after)
}

impl DaySettlement {
    /// The line of the message feed.
    pub fn message(&self) -> String {
        format!(
            "【{}】{} {}｜{} {}｜{} {}｜{} {}｜{} {}（{}）",
            ZH.settle_title,
            ZH.settle_total,
            signed(self.total),
            ZH.origin_chan,
            signed(self.chan),
            ZH.origin_player,
            signed(self.player),
            ZH.origin_other,
            signed(self.other),
            ZH.settle_carry,
            signed(self.carry),
            ZH.settle_no_fees
        )
    }

    /// The rows of the card: a label and a value.
    pub fn rows(&self) -> Vec<(String, String)> {
        let mut rows = vec![
            (ZH.settle_total.to_string(), signed(self.total)),
            (ZH.origin_chan.to_string(), signed(self.chan)),
            (ZH.origin_player.to_string(), signed(self.player)),
            (ZH.origin_other.to_string(), signed(self.other)),
            (ZH.settle_carry.to_string(), signed(self.carry)),
            (ZH.settle_win_rate.to_string(), percent(self.chan_win_rate)),
            (ZH.settle_rules.to_string(), percent(self.rule_adherence)),
            (ZH.settle_watch_hits.to_string(), self.watch_hits.to_string()),
            (ZH.settle_her_orders.to_string(), self.chan_trades.to_string()),
        ];
        let (a, b) = (self.params_before, self.params_after);
        rows.push((ZH.param_trust.to_string(), change(a.trust, b.trust)));
        rows.push((ZH.param_confidence.to_string(), change(a.confidence, b.confidence)));
        rows.push((ZH.param_calm.to_string(), change(a.calm, b.calm)));
        for (tag, n) in &self.tags {
            rows.push((tag.word().to_string(), n.to_string()));
        }
        rows
    }

    /// The section of the day's journal.
    pub fn journal_text(&self) -> String {
        let mut text = format!("{JOURNAL_MARK}\n");
        for (label, value) in self.rows() {
            text.push_str(&format!("- {label}：{value}\n"));
        }
        text.push_str(&format!("- {}\n", ZH.settle_no_fees));
        if !self.unpriced.is_empty() {
            text.push_str(&format!("- {}：{}\n", ZH.settle_unpriced, self.unpriced.join("、")));
        }
        text
    }

    /// The lines the review round is told.
    pub fn prompt_text(&self) -> String {
        let mut text = format!("【今日结算（{}）】", ZH.settle_no_fees);
        for (label, value) in self.rows() {
            text.push_str(&format!("\n  {label}：{value}"));
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chan::clock::slot_time_us;
    use crate::chan::trades::{Closed, DecisionRecord, ExitKind};

    const DAY: u32 = 20_261_209;

    fn px(text: &str) -> Price {
        text.parse().unwrap()
    }

    fn fill(symbol: &str, side: Side, origin: Origin, qty: u64, price: &str) -> DayFill {
        DayFill {
            symbol: symbol.into(),
            side,
            origin,
            qty,
            px: px(price),
        }
    }

    fn open(symbol: &str, q: i64, prev: &str) -> OpenHolding {
        OpenHolding {
            symbol: symbol.into(),
            q_open: q,
            prev_close: Some(px(prev)),
            last: None,
        }
    }

    fn table(rows: &[(&str, &str, &str)]) -> impl Fn(&str) -> Option<DayClose> {
        let map: BTreeMap<String, DayClose> = rows
            .iter()
            .map(|(s, prev, last)| {
                (
                    s.to_string(),
                    DayClose {
                        prev: (!prev.is_empty()).then(|| px(prev)),
                        last: px(last),
                    },
                )
            })
            .collect();
        move |s| map.get(s).copied()
    }

    /// Two symbols, three origins, a position carried over and one sold out.
    fn scene() -> (Vec<DayFill>, Vec<OpenHolding>) {
        let fills = vec![
            fill("600519", Side::Buy, Origin::Chan, 200, "1500.00"),
            fill("600519", Side::Buy, Origin::Player, 100, "1510.50"),
            fill("600519", Side::Sell, Origin::Other, 100, "1495.25"),
            fill("000001", Side::Sell, Origin::Chan, 1_000, "11.20"),
            fill("000001", Side::Sell, Origin::Player, 500, "11.31"),
            fill("000001", Side::Buy, Origin::Other, 300, "11.05"),
        ];
        // 600519: 500 held at the open, 000001: 1,500 held at the open and 700 left in the end.
        (
            fills,
            vec![open("600519", 500, "1490.00"), open("000001", 1_500, "11.00")],
        )
    }

    #[test]
    fn settlement_buckets_sum_to_the_total() {
        let (fills, opens) = scene();
        let closes = table(&[("600519", "1490.00", "1512.30"), ("000001", "11.00", "11.18")]);
        let b = buckets(&fills, &opens, &closes);
        assert_eq!(b.unpriced, Vec::<String>::new());
        assert_eq!(b.total.0, b.chan.0 + b.player.0 + b.other.0 + b.carry.0);

        // The change of the positions' value plus the cash the trades moved, worked out the plain way.
        let unit = |p: &str| Amount::per_unit(&px(p)).0;
        let mut plain = 0i128;
        for (symbol, pc, c) in [("600519", "1490.00", "1512.30"), ("000001", "11.00", "11.18")] {
            let q_open = opens.iter().find(|o| o.symbol == symbol).map_or(0, |o| o.q_open);
            let mut q_close = i128::from(q_open);
            let mut cash = 0i128;
            for f in fills.iter().filter(|f| f.symbol == symbol) {
                match f.side {
                    Side::Buy => {
                        q_close += i128::from(f.qty);
                        cash -= unit(&f.px.to_string()) * i128::from(f.qty);
                    }
                    Side::Sell => {
                        q_close -= i128::from(f.qty);
                        cash += unit(&f.px.to_string()) * i128::from(f.qty);
                    }
                }
            }
            plain += q_close * unit(c) - i128::from(q_open) * unit(pc) + cash;
        }
        assert_eq!(b.total.0, plain, "the four parts are the whole day");
        assert!(b.total.0 != 0 && b.chan.0 != 0 && b.player.0 != 0 && b.other.0 != 0 && b.carry.0 != 0);
    }

    #[test]
    fn settlement_attributes_buys_by_the_close_and_sells_by_the_gap_to_the_close() {
        let closes = table(&[("600519", "1490.00", "1512.30")]);
        // A buy at 1,500.00 of 200 shares with the close at 1,512.30 made 12.30 a share.
        let b = buckets(&[fill("600519", Side::Buy, Origin::Chan, 200, "1500.00")], &[], &closes);
        assert_eq!(signed(b.chan), "+2,460.00");
        assert_eq!(b.carry, Amount::ZERO);
        // A sell at 1,495.25 of 100 shares gave up 17.05 a share against the close.
        let b = buckets(
            &[fill("600519", Side::Sell, Origin::Other, 100, "1495.25")],
            &[],
            &closes,
        );
        assert_eq!(signed(b.other), "-1,705.00");
        // The position carried over made the close less the previous close a share.
        let b = buckets(&[], &[open("600519", 500, "1490.00")], &closes);
        assert_eq!(signed(b.carry), "+11,150.00");
        assert_eq!(b.total, b.carry);
        // A short position carried over made the opposite.
        let b = buckets(&[], &[open("600519", -100, "1490.00")], &closes);
        assert_eq!(signed(b.carry), "-2,230.00");
    }

    #[test]
    fn a_symbol_without_a_price_is_left_out_and_named() {
        let closes = table(&[("600519", "", "1512.30")]);
        let fills = [
            fill("600519", Side::Buy, Origin::Chan, 100, "1500.00"),
            fill("000001", Side::Buy, Origin::Chan, 100, "11.00"),
        ];
        let b = buckets(&fills, &[], &closes);
        assert_eq!(b.unpriced, ["000001"]);
        assert_eq!(signed(b.chan), "+1,230.00");
        // A carried position needs its previous close.
        let b = buckets(
            &[],
            &[OpenHolding {
                prev_close: None,
                ..open("600519", 100, "1.00")
            }],
            &closes,
        );
        assert_eq!(b.unpriced, ["600519"]);
        assert_eq!(b.carry, Amount::ZERO);
    }

    fn decision(action: &str, rule: Option<&str>, skipped: bool, minute: u8) -> DecisionRecord {
        DecisionRecord {
            id: format!("{DAY}-{minute}"),
            ts_us: slot_time_us(DAY, (10, minute)).unwrap(),
            turn: "event".into(),
            action: action.into(),
            symbol: Some("600519".into()),
            qty_req: Some(100),
            qty_sent: Some(100),
            price_req: None,
            price_sent: None,
            rule: rule.map(str::to_string),
            confidence: None,
            client_ref: None,
            skipped: skipped.then(|| "paused".to_string()),
            say: String::new(),
        }
    }

    fn closed(pnl: &str, minute: u8) -> Closed {
        Closed {
            lot_id: "L1".into(),
            symbol: "600519".into(),
            qty: 100,
            exit_px: px("10.00"),
            r: None,
            pnl: pnl.into(),
            exit_kind: ExitKind::Manual,
            by: "chan".into(),
            closed_us: slot_time_us(DAY, (11, minute)).unwrap(),
        }
    }

    #[test]
    fn settlement_win_rate_and_rule_adherence() {
        let mut trades = Trades::default();
        for d in [
            decision("buy", Some("R2"), false, 1),
            decision("buy", None, false, 2),
            decision("buy", Some("free"), false, 3),
            decision("buy", Some("R3"), true, 4),
            decision("sell", Some("R2"), false, 5),
        ] {
            trades.record_decision(d);
        }
        // The first three lots made, lost and made nothing; the last was closed another day.
        let mut yesterday = closed("500.00", 5);
        yesterday.closed_us = slot_time_us(DAY - 1, (11, 5)).unwrap();
        let mut book = trades;
        for c in [closed("123.45", 1), closed("-0.01", 2), closed("0.00", 3), yesterday] {
            book = with_closed(book, c);
        }
        let closes = table(&[]);
        let tags = BTreeMap::from([(Tag::Chased, 2)]);
        let (a, b) = (ParamsView::default(), ParamsView::default());
        let s = settle(&SettleIn {
            day: DAY,
            fills: &[fill("600519", Side::Buy, Origin::Chan, 100, "1.00")],
            open: &[],
            closes: &closes,
            trades: &book,
            tags: &tags,
            watch_hits: 2,
            params: (a, b),
        });
        // One of three closed lots made money; of three buys sent, one named a rule of her method.
        assert_eq!(s.chan_win_rate, Some(1.0 / 3.0));
        assert_eq!(s.rule_adherence, Some(1.0 / 3.0));
        assert_eq!((s.watch_hits, s.chan_trades), (2, 1));
        assert_eq!(s.tags.get(&Tag::Chased), Some(&2));
        assert_eq!(s.unpriced, ["600519"], "no price for the symbol");
        // Without closed lots and buys there are no rates.
        let empty = settle(&SettleIn {
            day: DAY,
            fills: &[],
            open: &[],
            closes: &closes,
            trades: &Trades::default(),
            tags: &BTreeMap::new(),
            watch_hits: 0,
            params: (a, b),
        });
        assert_eq!((empty.chan_win_rate, empty.rule_adherence), (None, None));
    }

    /// The record with `closed` among its closed lots, by way of the file it is kept in.
    fn with_closed(book: Trades, closed: Closed) -> Trades {
        let mut value: serde_json::Value = serde_json::from_str(&book.to_json()).unwrap();
        value["closed"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::to_value(closed).unwrap());
        Trades::from_json(&value.to_string()).unwrap()
    }

    #[test]
    fn the_text_of_a_settlement_says_the_parts_and_that_fees_are_not_in_it() {
        let (fills, opens) = scene();
        let closes = table(&[("600519", "1490.00", "1512.30"), ("000001", "11.00", "11.18")]);
        let tags = BTreeMap::from([(Tag::Chased, 1)]);
        let s = settle(&SettleIn {
            day: DAY,
            fills: &fills,
            open: &opens,
            closes: &closes,
            trades: &Trades::default(),
            tags: &tags,
            watch_hits: 0,
            params: (
                ParamsView {
                    trust: 50.0,
                    ..ParamsView::default()
                },
                ParamsView {
                    trust: 52.0,
                    ..ParamsView::default()
                },
            ),
        });
        let line = s.message();
        assert!(line.starts_with("【今日结算】总计 "), "{line}");
        for part in ["昆仑酱 ", "你 ", "其他终端 ", "隔夜持仓 ", "不含手续费"] {
            assert!(line.contains(part), "{part} in {line}");
        }
        let journal = s.journal_text();
        assert!(
            journal.starts_with(JOURNAL_MARK) && journal.contains("信赖：50 → 52"),
            "{journal}"
        );
        assert!(journal.contains("追价：1"));
        assert!(s.prompt_text().starts_with("【今日结算（不含手续费）】"));
        assert_eq!(signed(Amount::from_units(0)), "0.00");
        assert_eq!(signed(Amount::from_units(-5)), "-5.00");
        assert_eq!(signed(Amount::from_units(1234)), "+1,234.00");
    }
}
