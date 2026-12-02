//! Drawdown backfill from the end-of-day exports: the drawdown a market's tracks, accounts, funds,
//! and total carry into the oldest kept day, measured from the service's own end-of-day history.
//!
//! A state written before the drawdown was kept holds its kept days without closes and its books
//! without drawdown ([`super::drawdown`]). At startup ([`crate::engine::actor::Engine::backfill_drawdown`])
//! every market with such a kept day is backfilled once, from the newest revision of every
//! end-of-day export ([`crate::store::eod`]) of a day before its oldest kept day `K0`, ascending:
//!
//! | Node | Series | Per end-of-day day `d` with a row of the node |
//! |---|---|---|
//! | track (account × symbol × trade class, currency) | `S = cum_realized + unrealized` of its symbol row; `cum_realized − realized` at the start of the day | the day's steps at a daily granularity from `q_open` and `qty` ([`drawdown::day_steps`]), the close point at `S` ([`DrawdownTrack::close_point`]), the rollover ([`DrawdownTrack::roll`]) |
//! | account, fund, total (per currency) | `S` of its account, fund, or total row | the close at `S` ([`DrawdownWindow::apply_close`]) |
//!
//! The accounts, funds, and total take only close points, exactly as the rollover applies them; a
//! track's steps are approximations wherever a round starts or ends within a day (see
//! [`super::drawdown`]). A track already held on the first day of the history starts its window at
//! that day's close. The result ([`Carried`]) is the state the tracks start `K0` with and the node
//! windows before the close of `K0`; [`Ledger::apply_drawdown_backfill`](super::book::Ledger::apply_drawdown_backfill)
//! takes it through the kept days to the current day.
//!
//! With the price ranges of the history's days ([`carry_with_extremes`]) every existing window
//! takes the day's adverse point before its close point, as the rollover does: a symbol line held
//! at the close (`qty`, valued at its `mark`, the day's close) is worth
//! `S + qty × (adverse − mark)` at the adverse price of its symbol's range, and an account, fund,
//! or total line takes its `S` plus that difference of each of its symbol lines. A line without a
//! range or a mark, and a flat one, takes no adverse point of its own.
//!
//! Every function here is a function of the rows it is given: reading the files is the caller's.

use std::collections::BTreeMap;

use kunlun_common::account_id::FullAccount;
use kunlun_common::market::{Market, Price};
use kunlun_common::position::{
    Amount, Ccy, DrawdownTrack, DrawdownWindow, FundId, PositionKey, Qty, SymbolKey, TradeClass,
};
use serde_json::Value;

use super::drawdown::{self, Closes, DrawdownNode, Extremes, NodeWindows};

/// One symbol row of an end-of-day export, reduced to what the backfill needs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrackPoint {
    /// Position track.
    pub key: PositionKey,
    /// Trade currency.
    pub ccy: Ccy,
    /// Position at the start of the day.
    pub q_open: Qty,
    /// Position at the end of the day.
    pub qty: Qty,
    /// P&L to date at the start of the day: `cum_realized − realized`.
    pub s_start: Amount,
    /// P&L to date at the close: `cum_realized + unrealized`.
    pub s: Amount,
    /// The row's mark, the day's close; `None` when the row has none.
    pub close: Option<Price>,
}

impl TrackPoint {
    /// The P&L to date at the adverse price of the symbol's range in `extremes`:
    /// `s + qty × (adverse − close)`; `None` for a flat position, without a range, or without a
    /// close.
    pub fn adverse_s(&self, extremes: &Extremes) -> Option<Amount> {
        let adverse = extremes.get(&self.key.sym)?.adverse(self.qty)?;
        let close = self.close?;
        Some(
            self.s + Amount::per_unit(&adverse).saturating_mul_qty(self.qty)
                - Amount::per_unit(&close).saturating_mul_qty(self.qty),
        )
    }
}

/// One account, fund, or total row of an end-of-day export: its P&L to date at the close.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodePoint {
    /// Node.
    pub node: DrawdownNode,
    /// Currency.
    pub ccy: Ccy,
    /// P&L to date at the close: `cum_realized + unrealized`.
    pub s: Amount,
}

/// The rows of the end-of-day export of one market and day that the backfill reads.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EodPoints {
    /// Trading day.
    pub day: u32,
    /// Symbol rows.
    pub tracks: Vec<TrackPoint>,
    /// Account, fund, and total rows.
    pub nodes: Vec<NodePoint>,
}

/// What the tracks and nodes of one market carry into the oldest kept day.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Carried {
    /// Drawdown each track starts the day with, per track and currency; tracks without drawdown
    /// are left out.
    pub tracks: BTreeMap<(PositionKey, Ccy), DrawdownTrack>,
    /// Windows of the accounts, funds, and total before the day's close.
    pub nodes: NodeWindows,
}

fn text<'v>(row: &'v Value, k: &str) -> Result<&'v str, String> {
    row.get(k)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("{k} is missing"))
}

fn amount(row: &Value, k: &str) -> Result<Amount, String> {
    let t = text(row, k)?;
    t.parse().map_err(|e| format!("{k} {t:?}: {e}"))
}

fn qty(row: &Value, k: &str) -> Result<Qty, String> {
    row.get(k)
        .and_then(Value::as_i64)
        .ok_or_else(|| format!("{k} is missing"))
}

fn ccy(row: &Value) -> Result<Ccy, String> {
    let t = text(row, "ccy")?;
    t.parse().map_err(|_| format!("ccy {t:?} is not a currency"))
}

fn account(row: &Value) -> Result<FullAccount, String> {
    let t = text(row, "full_account")?;
    t.parse().map_err(|e| format!("full_account {t:?}: {e}"))
}

/// The fund of a fund code: four ASCII letters or digits.
fn fund(row: &Value) -> Result<FundId, String> {
    let t = text(row, "fund")?;
    let b: FundId = t
        .as_bytes()
        .try_into()
        .map_err(|_| format!("fund {t:?} is not a fund code"))?;
    if b.iter().all(u8::is_ascii_alphanumeric) {
        Ok(b)
    } else {
        Err(format!("fund {t:?} is not a fund code"))
    }
}

/// `S` of a PnL row: `cum_realized + unrealized`.
fn to_date(row: &Value) -> Result<Amount, String> {
    Ok(amount(row, "cum_realized")? + amount(row, "unrealized")?)
}

fn track_point(market: Market, row: &Value) -> Result<TrackPoint, String> {
    let symbol = text(row, "symbol")?;
    if symbol.is_empty() {
        return Err("empty symbol".into());
    }
    let class = row
        .get("trade_class")
        .and_then(Value::as_u64)
        .and_then(|c| u8::try_from(c).ok())
        .and_then(TradeClass::from_u8)
        .ok_or("trade_class is missing or unknown")?;
    let cum = amount(row, "cum_realized")?;
    let close = match row.get("mark") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let t = v.as_str().ok_or("mark is not a price")?;
            Some(t.parse::<Price>().map_err(|e| format!("mark {t:?}: {e}"))?)
        }
    };
    Ok(TrackPoint {
        key: PositionKey::new(account(row)?, SymbolKey::new(market, symbol), class),
        ccy: ccy(row)?,
        q_open: qty(row, "q_open")?,
        qty: qty(row, "qty")?,
        s_start: cum - amount(row, "realized")?,
        s: cum + amount(row, "unrealized")?,
        close,
    })
}

impl EodPoints {
    /// The symbol, account, fund, and total rows among `rows`, the lines of the end-of-day export
    /// of `market` and `day`; lot, order, and carry lines are skipped. A row of those levels that
    /// lacks a field or holds a value that does not parse is an error.
    pub fn parse(market: Market, day: u32, rows: &[Value]) -> Result<EodPoints, String> {
        let mut out = EodPoints {
            day,
            ..EodPoints::default()
        };
        for (i, row) in rows.iter().enumerate() {
            if row.get("kind").and_then(Value::as_str) != Some("pnl") {
                continue;
            }
            let at = |e: String| format!("row {}: {e}", i + 1);
            let node = match row.get("level").and_then(Value::as_str) {
                Some("symbol") => {
                    out.tracks.push(track_point(market, row).map_err(at)?);
                    continue;
                }
                Some("account") => DrawdownNode::Account(account(row).map_err(at)?),
                Some("fund") => DrawdownNode::Fund(fund(row).map_err(at)?),
                Some("total") => DrawdownNode::Total,
                _ => {
                    continue;
                }
            };
            out.nodes.push(NodePoint {
                node,
                ccy: ccy(row).map_err(at)?,
                s: to_date(row).map_err(at)?,
            });
        }
        Ok(out)
    }
}

/// The closes of an end-of-day summary of `market` (its `closes`: `symbol`, `close`).
pub fn summary_closes(market: Market, summary: &Value) -> Result<Closes, String> {
    let list = summary
        .get("closes")
        .and_then(Value::as_array)
        .ok_or("the summary has no closes")?;
    let mut out = Closes::new();
    for c in list {
        let symbol = text(c, "symbol")?;
        if symbol.is_empty() {
            return Err("a close without a symbol".into());
        }
        let t = text(c, "close")?;
        let px: Price = t.parse().map_err(|e| format!("close {t:?} of {symbol}: {e}"))?;
        out.insert(SymbolKey::new(market, symbol), px);
    }
    Ok(out)
}

/// What the end-of-day `days` of `market` (ascending) leave the tracks and nodes with, with the
/// closes alone (see the module documentation).
pub fn carry(market: Market, days: &[EodPoints]) -> Carried {
    carry_with_extremes(market, days, &BTreeMap::new())
}

/// What the end-of-day `days` of `market` (ascending) leave the tracks and nodes with when each
/// day also takes the adverse points of its price ranges `extremes` (per trading day; a day
/// without an entry has none), see the module documentation.
pub fn carry_with_extremes(market: Market, days: &[EodPoints], extremes: &BTreeMap<u32, Extremes>) -> Carried {
    let none = Extremes::new();
    let mut tracks: BTreeMap<(PositionKey, Ccy), DrawdownTrack> = BTreeMap::new();
    let mut nodes = NodeWindows::new();
    for d in days {
        let ranges = extremes.get(&d.day).unwrap_or(&none);
        // Per node: the sum of its symbol lines' adverse differences `S_adv − S`.
        let mut adverse: BTreeMap<(DrawdownNode, Ccy), Amount> = BTreeMap::new();
        for p in &d.tracks {
            let s_adv = p.adverse_s(ranges);
            let t = tracks.entry((p.key.clone(), p.ccy)).or_default();
            for step in drawdown::day_steps(p.q_open, p.qty, p.s_start, p.s, t.window.is_some()) {
                step.apply(t, d.day);
            }
            if let Some(s) = s_adv {
                t.extreme_point(s);
                let account = p.key.account;
                for node in [
                    DrawdownNode::Account(account),
                    DrawdownNode::Fund(account.fund),
                    DrawdownNode::Total,
                ] {
                    *adverse.entry((node, p.ccy)).or_default() += s - p.s;
                }
            }
            t.close_point(d.day, p.s, p.qty != 0);
            t.roll();
        }
        for p in &d.nodes {
            let key = (p.node, market, p.ccy);
            let mut slot = nodes.get(&key).copied();
            if let Some(w) = slot.as_mut() {
                w.extreme(p.s + adverse.get(&(p.node, p.ccy)).copied().unwrap_or_default());
            }
            DrawdownWindow::apply_close(&mut slot, d.day, p.s);
            if let Some(w) = slot {
                nodes.insert(key, w);
            }
        }
    }
    tracks.retain(|_, t| !t.is_empty());
    Carried { tracks, nodes }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn a(s: &str) -> Amount {
        s.parse().unwrap()
    }

    fn sym_row(symbol: &str, q_open: i64, qty: i64, cum: &str, realized: &str, unrealized: &str) -> Value {
        json!({ "kind": "pnl", "level": "symbol", "fund": "A001", "full_account": "A0010000001", "market": "cna",
            "symbol": symbol, "trade_class": 0, "ccy": "CNY", "q_open": q_open, "qty": qty,
            "cum_realized": cum, "realized": realized, "unrealized": unrealized })
    }

    fn node_row(level: &str, cum: &str, unrealized: &str) -> Value {
        json!({ "kind": "pnl", "level": level, "fund": "A001", "full_account": "A0010000001", "ccy": "CNY",
            "cum_realized": cum, "realized": "0", "unrealized": unrealized })
    }

    #[test]
    fn rows_parse_into_points() {
        let rows = vec![
            json!({ "kind": "lot", "qty": 100 }),
            sym_row("600519", 0, 100, "-5", "-5", "200"),
            json!({ "kind": "pnl", "level": "order", "row": "carry" }),
            node_row("account", "-5", "200"),
            node_row("fund", "-5", "200"),
            node_row("total", "-5", "200"),
        ];
        let p = EodPoints::parse(Market::CnA, 20261030, &rows).unwrap();
        assert_eq!(p.tracks.len(), 1);
        let t = &p.tracks[0];
        assert_eq!(
            (
                t.key.sym.symbol.as_ref(),
                t.key.class,
                t.ccy,
                t.q_open,
                t.qty,
                t.s_start,
                t.s
            ),
            ("600519", TradeClass::Cash, Ccy::CNY, 0, 100, a("0"), a("195"))
        );
        let nodes: Vec<(DrawdownNode, Amount)> = p.nodes.iter().map(|n| (n.node, n.s)).collect();
        assert_eq!(
            nodes,
            vec![
                (DrawdownNode::Account("A0010000001".parse().unwrap()), a("195")),
                (DrawdownNode::Fund(*b"A001"), a("195")),
                (DrawdownNode::Total, a("195"))
            ]
        );
        // A row that lacks a field is an error, so is a value that does not parse.
        let mut bad = sym_row("600519", 0, 100, "-5", "-5", "200");
        bad.as_object_mut().unwrap().remove("q_open");
        assert!(EodPoints::parse(Market::CnA, 20261030, &[bad])
            .unwrap_err()
            .contains("q_open"));
        assert!(EodPoints::parse(Market::CnA, 20261030, &[sym_row("600519", 0, 100, "x", "0", "0")]).is_err());
        let mut bad = node_row("fund", "0", "0");
        bad["fund"] = json!("A0");
        assert!(EodPoints::parse(Market::CnA, 20261030, &[bad]).is_err());
        // The mark is the close; a line without one has none, one that does not parse is an error.
        assert_eq!(t.close, None);
        let mut marked = sym_row("600519", 0, 100, "-5", "-5", "200");
        marked["mark"] = json!("10.50");
        assert_eq!(
            EodPoints::parse(Market::CnA, 20261030, &[marked.clone()])
                .unwrap()
                .tracks[0]
                .close,
            Some("10.50".parse().unwrap())
        );
        marked["mark"] = Value::Null;
        assert_eq!(
            EodPoints::parse(Market::CnA, 20261030, &[marked.clone()])
                .unwrap()
                .tracks[0]
                .close,
            None
        );
        marked["mark"] = json!(10.5);
        assert!(EodPoints::parse(Market::CnA, 20261030, &[marked]).is_err());
    }

    #[test]
    fn a_line_held_at_the_close_is_worth_its_adverse_price() {
        use super::drawdown::DayRange;
        let range = |lo: &str, hi: &str| {
            Extremes::from([(
                SymbolKey::new(Market::CnA, "600519"),
                DayRange::new(lo.parse().unwrap(), hi.parse().unwrap()).unwrap(),
            )])
        };
        let point = |qty: i64, s: &str, close: Option<&str>| TrackPoint {
            key: PositionKey::new(
                "A0010000001".parse().unwrap(),
                SymbolKey::new(Market::CnA, "600519"),
                TradeClass::Cash,
            ),
            ccy: Ccy::CNY,
            q_open: qty,
            qty,
            s_start: Amount::ZERO,
            s: a(s),
            close: close.map(|c| c.parse().unwrap()),
        };
        // 100 long at the low of 9.50 below the close of 10.20; 100 short at the high of 10.60.
        let r = range("9.50", "10.60");
        assert_eq!(point(100, "20", Some("10.20")).adverse_s(&r), Some(a("-50")));
        assert_eq!(point(-100, "-20", Some("10.20")).adverse_s(&r), Some(a("-60")));
        assert_eq!(point(0, "20", Some("10.20")).adverse_s(&r), None, "flat");
        assert_eq!(point(100, "20", None).adverse_s(&r), None, "without a close");
        assert_eq!(
            point(100, "20", Some("10.20")).adverse_s(&Extremes::new()),
            None,
            "without a range"
        );
        // A day of the history with the range: the window of the track, and the account's.
        let rows = |s: &str, mark: &str| {
            let mut sym = sym_row("600519", 100, 100, "0", "0", s);
            sym["mark"] = json!(mark);
            vec![sym, node_row("account", "0", s)]
        };
        let days = vec![
            EodPoints::parse(Market::CnA, 20261102, &rows("20", "10.20")).unwrap(),
            EodPoints::parse(Market::CnA, 20261103, &rows("30", "10.30")).unwrap(),
        ];
        let extremes = BTreeMap::from([(20261102, range("9", "10.5")), (20261103, range("9.50", "10.60"))]);
        let c = carry_with_extremes(Market::CnA, &days, &extremes);
        let k = (
            PositionKey::new(
                "A0010000001".parse().unwrap(),
                SymbolKey::new(Market::CnA, "600519"),
                TradeClass::Cash,
            ),
            Ccy::CNY,
        );
        // Held before the history: the first close starts the window, its low is not taken; the
        // second day's low of 9.50 is at -50, 70 below the peak of 20.
        let w = |base: &str, peak: &str, mdd: &str| DrawdownWindow {
            since_day: 20261102,
            base: a(base),
            peak: a(peak),
            mdd: a(mdd),
        };
        assert_eq!(c.tracks[&k].window, Some(w("20", "30", "70")));
        assert_eq!(
            c.nodes[&(
                DrawdownNode::Account("A0010000001".parse().unwrap()),
                Market::CnA,
                Ccy::CNY
            )],
            w("20", "30", "70")
        );
        assert_eq!(carry(Market::CnA, &days).tracks[&k].window, Some(w("20", "30", "0")));
    }

    #[test]
    fn summaries_give_their_closes() {
        let s = json!({ "closes": [{ "symbol": "600519", "close": "1700.00", "prev_close": "1690.00" }, { "symbol": "600000", "close": "10.5", "prev_close": null }] });
        let c = summary_closes(Market::CnA, &s).unwrap();
        assert_eq!(
            c.get(&SymbolKey::new(Market::CnA, "600519")),
            Some(&"1700.00".parse().unwrap())
        );
        assert_eq!(c.len(), 2);
        assert!(summary_closes(Market::CnA, &json!({ "closes": [] }))
            .unwrap()
            .is_empty());
        assert!(summary_closes(Market::CnA, &Value::Null).is_err(), "a missing summary");
        assert!(summary_closes(
            Market::CnA,
            &json!({ "closes": [{ "symbol": "600519", "close": "x" }] })
        )
        .is_err());
    }

    #[test]
    fn the_history_gives_rounds_and_node_windows() {
        let day = |d: u32, tracks: Vec<Value>, nodes: Vec<Value>| {
            let rows: Vec<Value> = tracks.into_iter().chain(nodes).collect();
            EodPoints::parse(Market::CnA, d, &rows).unwrap()
        };
        let days = vec![
            // Held before the history: its window starts at the first close.
            day(
                20261102,
                vec![
                    sym_row("600000", 300, 300, "0", "0", "50"),
                    sym_row("600519", 0, 100, "0", "0", "100"),
                ],
                vec![node_row("account", "0", "150")],
            ),
            day(
                20261103,
                vec![
                    sym_row("600000", 300, 300, "0", "0", "-20"),
                    sym_row("600519", 100, 100, "0", "0", "-60"),
                ],
                vec![node_row("account", "0", "-80")],
            ),
            // 600519 sold back to zero at 30 realized; 600000 crosses zero to a short position.
            day(
                20261104,
                vec![
                    sym_row("600000", 300, -100, "40", "40", "-10"),
                    sym_row("600519", 100, 0, "30", "30", "0"),
                ],
                vec![node_row("account", "70", "-10")],
            ),
            // 600519 bought again: the next round starts at the realized of the start of the day.
            day(
                20261105,
                vec![
                    sym_row("600000", -100, -100, "40", "0", "5"),
                    sym_row("600519", 0, 200, "30", "0", "-25"),
                ],
                vec![node_row("account", "70", "-20")],
            ),
        ];
        let c = carry(Market::CnA, &days);
        let k = |s: &str| {
            (
                PositionKey::new(
                    "A0010000001".parse().unwrap(),
                    SymbolKey::new(Market::CnA, s),
                    TradeClass::Cash,
                ),
                Ccy::CNY,
            )
        };
        let w = |since_day, base: &str, peak: &str, mdd: &str| {
            Some(DrawdownWindow {
                since_day,
                base: a(base),
                peak: a(peak),
                mdd: a(mdd),
            })
        };
        // 600000: window from 50 on 1102, ended on 1104 at 30 (the close's S), then the short
        // round from 30 with the closes 30 and 45.
        assert_eq!(
            c.tracks[&k("600000")],
            DrawdownTrack {
                window: w(20261104, "30", "45", "0"),
                ended: None
            }
        );
        // 600519: the first round 0 → 100 → -60, ended at 30; the second from 30 with its close 5.
        assert_eq!(
            c.tracks[&k("600519")],
            DrawdownTrack {
                window: w(20261105, "30", "30", "25"),
                ended: None
            }
        );
        let acc = c.nodes[&(
            DrawdownNode::Account("A0010000001".parse().unwrap()),
            Market::CnA,
            Ccy::CNY,
        )];
        assert_eq!(
            acc,
            DrawdownWindow {
                since_day: 20261102,
                base: a("150"),
                peak: a("150"),
                mdd: a("230")
            }
        );
        // A track flat over the whole history carries nothing.
        let flat = carry(
            Market::CnA,
            &[day(20261102, vec![sym_row("000001", 0, 0, "-3", "-3", "0")], vec![])],
        );
        assert!(flat.tracks.is_empty());
    }
}
