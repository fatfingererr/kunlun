//! Turns the lines of a script into the steps of an explanation and drops what does not hold.
//!
//! Nothing is mended and nothing is made up: a sentence or a drawing that fails a check is left out,
//! the others are kept as they were written. The checks, in the words of what they protect:
//!
//! - a `看` names a symbol of the sheet, or the switch is skipped and the drawings that follow are
//!   dropped until the next good `看` (the sentences still play, but a key in them no longer has a
//!   table to be read in);
//! - a `{KEY}` in a sentence is a price of the symbol's sheet, or the sentence is dropped, because
//!   with the key taken out it would not read;
//! - a drawing is at a key, or at a price the reply or the player quoted and within 30 % of the price
//!   of the day; an arrow at a key that has no time becomes a line, a box over a stretch of time the
//!   sheet does not have is a box over the day;
//! - a name is cut to [`NAME_MAX`](super::NAME_MAX) characters, or taken from the key when it is empty;
//! - a drawing like one already made (same kind, same place) is not made again, the step points at
//!   the first one;
//! - a sentence about orders with a range of prices ("64.5 到 65.05") whose ends are not both numbers
//!   of the reply or of the player's line is dropped, and so is a sentence with a word of advice
//!   (加仓, 止损, …) that neither of them used; the drawings that come with a dropped sentence go with
//!   it;
//! - a sentence longer than [`SAY_MAX`] is cut at a comma into two, and the drawings stay with the
//!   first; at most [`STEPS_MAX`] steps are kept, and fewer than [`STEPS_MIN`] is not a script worth
//!   playing.
//!
//! What is dropped is counted by reason, the reason's name only, never the text, so that it can be
//! logged. Pure.

use std::collections::{BTreeMap, BTreeSet};

use kunlun_client::Price;
use kunlun_trading_app::model::chart_objects::{price_value, Anchor, ArrowDir, Geometry};

use super::script::{DrawLine, Line, Parsed, Span, Spot};
use super::sheet::{price_plain, Sheet, SymbolSheet};
use super::{split_long, DrawRef, Mood, Planned, Role, Step, NAME_MAX, STEPS_MAX, STEPS_MIN};

/// How far from the price of the day a price written out may be, as a share of it.
pub const NEAR: f64 = 0.30;
/// The most drawings that come with one sentence; the others wait for the next.
pub const DRAWS_PER_STEP: usize = 2;
/// Words that are advice by themselves.
const ADVICE: [&str; 11] = [
    "加仓", "减仓", "清仓", "满仓", "抄底", "止损", "止盈", "买进", "卖出", "停手", "追",
];
/// Words that say a sentence is about orders, besides the words of advice.
const ORDERS: [&str; 6] = ["接", "挂", "捡", "买", "卖", "收"];
/// What may stand between the two prices of a range.
pub(super) const RANGE_MARKS: [&str; 7] = ["到", "至", "–", "—", "-", "~", "～"];

/// Why something of the script was dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Reason {
    /// A `看` of a symbol that has no sheet
    Look,
    /// A drawing with no chart to draw on: before a good `看`, or after a bad one
    DrawChart,
    /// A drawing that was left over when the symbol changed or the script ended
    DrawOverflow,
    /// A drawing at a price that is no key and was not quoted
    DrawPrice,
    /// A drawing at a price too far from the price of the day
    DrawRange,
    /// A drawing at a key the sheet does not have, or one that has no price
    DrawKey,
    /// A drawing that came with a sentence that was dropped
    WithSentence,
    /// A sentence with a key the sheet does not have
    Key,
    /// A sentence about orders with a range that is not the reply's or the player's
    OrderRange,
    /// A sentence with advice the reply and the player did not give
    NewAdvice,
}

impl Reason {
    /// The name that goes into the log.
    pub fn name(self) -> &'static str {
        match self {
            Reason::Look => "look",
            Reason::DrawChart => "draw_chart",
            Reason::DrawOverflow => "draw_overflow",
            Reason::DrawPrice => "draw_price",
            Reason::DrawRange => "draw_range",
            Reason::DrawKey => "draw_key",
            Reason::WithSentence => "with_sentence",
            Reason::Key => "key",
            Reason::OrderRange => "order_range",
            Reason::NewAdvice => "new_advice",
        }
    }
}

/// What the checks found, by name only.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    dropped: BTreeMap<Reason, u32>,
    /// Lines of the text that were not an action
    pub skipped_lines: u32,
    /// Numbers that look like prices in a sentence, written out and from nowhere: the sentence plays
    pub unknown_prices: u32,
    /// Drawings not made again because the same one was made before
    pub repeated: u32,
    /// Arrows made a line for want of a time
    pub arrows_as_lines: u32,
    /// Boxes put over the day for want of the stretch of time they asked for
    pub boxes_over_the_day: u32,
    /// Sentences cut in two for their length
    pub split: u32,
    /// Whether steps beyond [`STEPS_MAX`] were cut off
    pub truncated: bool,
}

impl Report {
    fn drop(&mut self, reason: Reason) {
        *self.dropped.entry(reason).or_default() += 1;
    }

    /// How many things were dropped for `reason`.
    pub fn dropped(&self, reason: Reason) -> u32 {
        self.dropped.get(&reason).copied().unwrap_or(0)
    }

    /// How many things were dropped in all.
    pub fn dropped_total(&self) -> u32 {
        self.dropped.values().sum()
    }

    /// The report as `name=count` words for the log; never any of the script's text.
    pub fn log_text(&self) -> String {
        let mut words: Vec<String> = self
            .dropped
            .iter()
            .map(|(reason, n)| format!("{}={n}", reason.name()))
            .collect();
        for (name, n) in [
            ("skipped_lines", self.skipped_lines),
            ("unknown_prices", self.unknown_prices),
            ("repeated", self.repeated),
            ("arrows_as_lines", self.arrows_as_lines),
            ("boxes_over_the_day", self.boxes_over_the_day),
            ("split", self.split),
        ] {
            if n > 0 {
                words.push(format!("{name}={n}"));
            }
        }
        if self.truncated {
            words.push("truncated=1".to_string());
        }
        words.join(" ")
    }
}

/// The steps made of a script and what was dropped on the way.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Checked {
    /// The steps, in the order they are played
    pub steps: Vec<Step>,
    /// What the checks found
    pub report: Report,
}

impl Checked {
    /// Whether there are enough steps to be worth playing.
    pub fn qualifies(&self) -> bool {
        self.steps.len() >= STEPS_MIN
    }
}

/// What the checks hold a script against.
#[derive(Debug, Clone, Copy)]
pub struct Context<'a> {
    /// The sheets of the symbols, as of the reply
    pub sheet: &'a Sheet,
    /// The reply being explained
    pub reply: &'a str,
    /// The player's line it answers; empty when she spoke first
    pub player: &'a str,
}

/// A number found in a text.
#[derive(Debug, Clone, Copy)]
pub(super) struct Found {
    pub(super) value: f64,
    pub(super) decimal: bool,
    pub(super) start: usize,
    pub(super) end: usize,
}

/// The numbers of `text` with where they are; a number is digits and, when a point and a digit follow,
/// the decimals.
pub(super) fn numbers(text: &str) -> Vec<Found> {
    let bytes = text.as_bytes();
    let mut found = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if !bytes[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        let start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        let mut decimal = false;
        if i + 1 < bytes.len() && bytes[i] == b'.' && bytes[i + 1].is_ascii_digit() {
            decimal = true;
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
        }
        if let Ok(value) = text[start..i].parse::<f64>() {
            found.push(Found {
                value,
                decimal,
                start,
                end: i,
            });
        }
    }
    found
}

/// A price as whole cents, to compare prices written in different ways.
pub(super) fn cents(value: f64) -> i64 {
    (value * 100.0).round() as i64
}

pub(super) fn price_cents(price: Price) -> i64 {
    cents(price_value(price))
}

/// The numbers the reply and the player used, as cents.
fn said_numbers(ctx: &Context<'_>) -> BTreeSet<i64> {
    numbers(ctx.reply)
        .into_iter()
        .chain(numbers(ctx.player))
        .map(|n| cents(n.value))
        .collect()
}

/// `text` with every `{KEY}` replaced by its price in `sheet`; `None` when a key has no price there
/// (or there is no sheet).
fn fill_keys(text: &str, sheet: Option<&SymbolSheet>) -> Option<String> {
    let mut out = String::new();
    let mut rest = text;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else {
            out.push_str(&rest[open..]);
            return Some(out);
        };
        let inner = after[..close].trim();
        let is_key = !inner.is_empty()
            && inner.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
            && inner.chars().all(|c| c.is_ascii_alphanumeric());
        if is_key {
            let price = sheet?.price(&inner.to_ascii_uppercase())?;
            out.push_str(&price_plain(price));
        } else {
            out.push_str(&rest[open..open + close + 2]);
        }
        rest = &after[close + 1..];
    }
    out.push_str(rest);
    Some(out)
}

/// `text` without its `{…}` parts: what the model wrote out itself.
fn without_keys(text: &str) -> String {
    let mut out = String::new();
    let mut depth = false;
    for c in text.chars() {
        match c {
            '{' => depth = true,
            '}' if depth => depth = false,
            _ if !depth => out.push(c),
            _ => {}
        }
    }
    out
}

/// The first pair of adjacent prices in `text` with a mark of a range between them whose ends are not
/// both in `said`.
fn strange_range(text: &str, said: &BTreeSet<i64>) -> bool {
    let prices: Vec<Found> = numbers(text).into_iter().filter(|n| n.decimal).collect();
    prices.windows(2).any(|pair| {
        let between = text[pair[0].end..pair[1].start].trim();
        RANGE_MARKS.contains(&between)
            && !(said.contains(&cents(pair[0].value)) && said.contains(&cents(pair[1].value)))
    })
}

/// Whether `text` is about orders: it has a word of advice or one of the order words.
fn about_orders(text: &str) -> bool {
    ADVICE.iter().chain(ORDERS.iter()).any(|w| text.contains(w))
}

/// The words of advice in `text` that neither the reply nor the player used.
fn new_advice(text: &str, ctx: &Context<'_>) -> bool {
    ADVICE
        .iter()
        .any(|w| text.contains(w) && !ctx.reply.contains(w) && !ctx.player.contains(w))
}

/// The name a drawing at `key` has when the script gives none.
pub(super) fn builtin_name(key: &str) -> String {
    let word = |k: &str| match k {
        "NOW" => Some("现价"),
        "PC" => Some("昨收"),
        "DO" => Some("今开"),
        "DH" => Some("今高"),
        "DL" => Some("今低"),
        "YH" => Some("昨高"),
        "YL" => Some("昨低"),
        "COST" => Some("持仓成本"),
        _ => None,
    };
    if let Some(w) = word(key) {
        return w.to_string();
    }
    let (letter, n) = key.split_at(key.len().min(1));
    let segment = match n {
        "0" => "今日",
        "1" => "前段",
        "2" => "再前段",
        _ => "",
    };
    match (letter, segment.is_empty()) {
        ("P", false) => format!("{segment}POC"),
        ("H", false) => format!("{segment}价值区上缘"),
        ("L", false) => format!("{segment}价值区下缘"),
        ("O", _) => "挂单".to_string(),
        ("D", _) => "图上的线".to_string(),
        _ => key.to_string(),
    }
}

/// `name` cut to [`NAME_MAX`] characters, or `fallback` when it is empty.
fn tidy_name(name: &str, fallback: &str) -> String {
    let name = name.trim();
    let name = if name.is_empty() { fallback } else { name };
    name.chars().take(NAME_MAX).collect()
}

/// Where a drawing is, to tell whether one is like another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    Level(i64),
    Zone(i64, i64, i64, i64),
    Arrow(i64, i64),
}

fn place_of(shape: &Geometry) -> Option<Place> {
    Some(match shape {
        Geometry::HLine { price } => Place::Level(price_cents(*price)),
        Geometry::Rect { a, b } => {
            let (lo, hi) = (
                price_cents(a.price).min(price_cents(b.price)),
                price_cents(a.price).max(price_cents(b.price)),
            );
            Place::Zone(lo, hi, a.time_us.min(b.time_us), a.time_us.max(b.time_us))
        }
        Geometry::Arrow { at, .. } => Place::Arrow(at.time_us, price_cents(at.price)),
        _ => return None,
    })
}

/// The sentence being built, with what is drawn when it begins.
struct Pending {
    say: String,
    mood: Option<Mood>,
    draws: Vec<Planned>,
}

/// The state of a pass over the lines.
struct Run<'a> {
    ctx: &'a Context<'a>,
    said: BTreeSet<i64>,
    report: Report,
    steps: Vec<Step>,
    /// The symbol the chart shows now: the last good `看`
    shown: Option<String>,
    /// The sheet the keys are read in: that of the last `看` when it was good
    table: Option<&'a SymbolSheet>,
    mood: Option<Mood>,
    pending: Option<Pending>,
    /// Drawings made ready that wait for a sentence
    carry: Vec<Planned>,
    /// The sentence just before was dropped, and its drawings go with it
    dropping: bool,
    /// Drawings made so far, by symbol and place, with the step that made them
    made: Vec<(String, Place, DrawRef)>,
}

impl<'a> Run<'a> {
    fn new(ctx: &'a Context<'a>) -> Self {
        Run {
            ctx,
            said: said_numbers(ctx),
            report: Report::default(),
            steps: Vec::new(),
            shown: None,
            table: None,
            mood: None,
            pending: None,
            carry: Vec::new(),
            dropping: false,
            made: Vec::new(),
        }
    }

    fn look(&mut self, code: &str) {
        self.flush();
        self.leave_carry();
        self.dropping = false;
        self.mood = None;
        match self.ctx.sheet.symbol(code) {
            Some(sheet) => {
                self.shown = Some(code.to_string());
                self.table = Some(sheet);
            }
            None => {
                self.report.drop(Reason::Look);
                self.table = None;
            }
        }
    }

    /// Drops the drawings that waited for a sentence of the symbol being left.
    fn leave_carry(&mut self) {
        for _ in self.carry.drain(..) {
            self.report.drop(Reason::DrawOverflow);
        }
    }

    fn say(&mut self, text: &str) {
        self.flush();
        let mood = self.mood.take();
        self.dropping = false;
        let Some(said) = fill_keys(text, self.table) else {
            self.report.drop(Reason::Key);
            self.dropping = true;
            return;
        };
        if about_orders(&said) && strange_range(&said, &self.said) {
            self.report.drop(Reason::OrderRange);
            self.dropping = true;
            return;
        }
        if new_advice(&said, self.ctx) {
            self.report.drop(Reason::NewAdvice);
            self.dropping = true;
            return;
        }
        let known: BTreeSet<i64> = self
            .table
            .into_iter()
            .flat_map(|t| t.prices())
            .map(price_cents)
            .chain(self.said.iter().copied())
            .collect();
        for n in numbers(&without_keys(text)).into_iter().filter(|n| n.decimal) {
            if !known.contains(&cents(n.value)) {
                self.report.unknown_prices += 1;
            }
        }
        let take = self.carry.len().min(DRAWS_PER_STEP);
        self.pending = Some(Pending {
            say: said,
            mood,
            draws: self.carry.drain(..take).collect(),
        });
    }

    fn draw(&mut self, line: &DrawLine) {
        if self.dropping {
            self.report.drop(Reason::WithSentence);
            return;
        }
        let Some(table) = self.table else {
            self.report.drop(Reason::DrawChart);
            return;
        };
        let Some(planned) = self.plan(line, table) else {
            return;
        };
        match &mut self.pending {
            Some(p) if p.draws.len() < DRAWS_PER_STEP && self.carry.is_empty() => p.draws.push(planned),
            _ => self.carry.push(planned),
        }
    }

    /// A price of a drawing: a key of the sheet, or a price written out that was quoted and is near
    /// the price of the day.
    fn price_of(&mut self, spot: &Spot, table: &SymbolSheet) -> Option<Price> {
        match spot {
            Spot::Key(key) => {
                let price = table.price(key);
                if price.is_none() {
                    self.report.drop(Reason::DrawKey);
                }
                price
            }
            Spot::Price(price) => {
                if !self.said.contains(&price_cents(*price)) {
                    self.report.drop(Reason::DrawPrice);
                    return None;
                }
                let near = table
                    .now()
                    .is_none_or(|now| (price_value(*price) - price_value(now)).abs() <= NEAR * price_value(now));
                if !near {
                    self.report.drop(Reason::DrawRange);
                    return None;
                }
                Some(*price)
            }
        }
    }

    fn plan(&mut self, line: &DrawLine, table: &SymbolSheet) -> Option<Planned> {
        match line {
            DrawLine::Level { at, name, role } => {
                let price = self.price_of(at, table)?;
                let fallback = match at {
                    Spot::Key(key) => builtin_name(key),
                    Spot::Price(p) => price_plain(*p),
                };
                Some(Planned::level(price, &tidy_name(name, &fallback), *role))
            }
            DrawLine::Zone { a, b, span, name, role } => {
                let (pa, pb) = (self.price_of(a, table)?, self.price_of(b, table)?);
                let times = match span {
                    Span::Key(key) => table.span(key),
                    Span::Today => None,
                }
                .unwrap_or_else(|| {
                    if matches!(span, Span::Key(_)) {
                        self.report.boxes_over_the_day += 1;
                    }
                    table.today
                });
                let zone_name = match (a, b) {
                    (Spot::Key(x), Spot::Key(y)) if x.starts_with('L') && y.starts_with('H') => "价值区".to_string(),
                    _ => "区间".to_string(),
                };
                Some(Planned::zone((pa, pb), times, &tidy_name(name, &zone_name), *role))
            }
            DrawLine::Arrow { at, name, role } => {
                let Some(price) = table.price(at) else {
                    self.report.drop(Reason::DrawKey);
                    return None;
                };
                let name = tidy_name(name, &builtin_name(at));
                match table.time(at) {
                    Some(time_us) => {
                        let low = matches!(at.as_str(), "DL" | "YL");
                        let neutral = if low { ArrowDir::Up } else { ArrowDir::Down };
                        Some(Planned::arrow(Anchor { time_us, price }, neutral, &name, *role))
                    }
                    None => {
                        self.report.arrows_as_lines += 1;
                        Some(Planned::level(price, &name, *role))
                    }
                }
            }
        }
    }

    /// Makes the pending sentence into a step (two when it is long).
    fn flush(&mut self) {
        let Some(pending) = self.pending.take() else {
            return;
        };
        let index = self.steps.len();
        let symbol = self.shown.clone();
        let mut draws = Vec::new();
        let mut again = Vec::new();
        for planned in pending.draws {
            let place = place_of(&planned.shape);
            let earlier = place.and_then(|place| {
                self.made
                    .iter()
                    .find(|(s, p, _)| Some(s) == symbol.as_ref() && *p == place)
                    .map(|(_, _, r)| *r)
            });
            match earlier {
                Some(reference) => {
                    self.report.repeated += 1;
                    again.push(reference);
                }
                None => {
                    if let (Some(place), Some(symbol)) = (place, &symbol) {
                        self.made.push((
                            symbol.clone(),
                            place,
                            DrawRef {
                                step: index,
                                draw: draws.len(),
                            },
                        ));
                    }
                    draws.push(planned);
                }
            }
        }
        let parts = split_long(&pending.say);
        self.report.split += u32::try_from(parts.len() - 1).unwrap_or(u32::MAX);
        for (n, say) in parts.into_iter().enumerate() {
            let first = n == 0;
            self.steps.push(Step {
                symbol: symbol.clone(),
                say,
                mood: pending.mood.filter(|_| first),
                draws: if first { std::mem::take(&mut draws) } else { Vec::new() },
                again: if first { std::mem::take(&mut again) } else { Vec::new() },
            });
        }
    }
}

/// Checks a read script against the sheet and the words of the reply and of the player.
pub fn run(parsed: &Parsed, ctx: &Context<'_>) -> Checked {
    let mut run = Run::new(ctx);
    run.report.skipped_lines = parsed.skipped;
    for line in &parsed.lines {
        match line {
            Line::Look(code) => run.look(code),
            Line::Mood(mood) => run.mood = Some(*mood),
            Line::Say(text) => run.say(text),
            Line::Draw(draw) => run.draw(draw),
        }
    }
    run.flush();
    run.leave_carry();
    let mut report = run.report;
    let mut steps = run.steps;
    if steps.len() > STEPS_MAX {
        steps.truncate(STEPS_MAX);
        report.truncated = true;
    }
    Checked { steps, report }
}

/// Reads and checks the text of a script.
pub fn check_text(text: &str, ctx: &Context<'_>) -> Checked {
    run(&super::script::parse(text), ctx)
}

/// The role a price gets when a line is made for it without a word of the script: a low is a support,
/// a high a resistance, anything else neutral.
pub fn role_of_key(key: &str) -> Role {
    match key {
        "DL" | "YL" => Role::Support,
        "DH" | "YH" => Role::Resist,
        _ => match key.as_bytes().first() {
            Some(b'L') => Role::Support,
            Some(b'H') => Role::Resist,
            _ => Role::Neutral,
        },
    }
}

#[cfg(test)]
mod tests {
    use kunlun_client::Price;

    use super::super::sheet::{Fact, SymbolSheet};
    use super::super::SAY_MAX;
    use super::*;

    fn price(text: &str) -> Price {
        text.parse().unwrap()
    }

    /// A sheet of one symbol from `KEY=price` words; a key whose name starts with `T:` has a time.
    fn table(symbol: &str, keys: &[(&str, &str)]) -> SymbolSheet {
        let mut list = Vec::new();
        for (key, value) in keys {
            let fact = if key.starts_with('S') {
                Fact::Span {
                    from_us: 100,
                    to_us: 200,
                    what: "段".into(),
                }
            } else {
                Fact::Price {
                    price: price(value),
                    time_us: matches!(*key, "DH" | "DL" | "YH" | "YL" | "DO").then_some(1_000),
                    what: String::new(),
                }
            };
            list.push((key.to_string(), fact));
        }
        SymbolSheet {
            symbol: symbol.into(),
            name: None,
            day: 20261209,
            today: (10, 20),
            keys: list,
        }
    }

    fn sheet() -> Sheet {
        Sheet {
            as_of_us: 1,
            symbols: vec![
                table(
                    "600036",
                    &[
                        ("NOW", "44.09"),
                        ("DH", "44.28"),
                        ("DL", "43.76"),
                        ("S0", "0"),
                        ("P0", "44.07"),
                        ("H0", "44.21"),
                        ("L0", "43.80"),
                        ("S1", "0"),
                        ("P1", "43.82"),
                        ("COST", "43.31"),
                    ],
                ),
                table(
                    "600887",
                    &[("NOW", "64.60"), ("P0", "64.42"), ("P1", "64.84"), ("COST", "65.05")],
                ),
            ],
        }
    }

    fn ctx<'a>(sheet: &'a Sheet, reply: &'a str, player: &'a str) -> Context<'a> {
        Context { sheet, reply, player }
    }

    fn says(checked: &Checked) -> Vec<&str> {
        checked.steps.iter().map(|s| s.say.as_str()).collect()
    }

    #[test]
    fn keys_become_the_prices_of_the_symbols_sheet_and_a_step_knows_its_symbol() {
        let sheet = sheet();
        let text =
            "说 开场白没有商品。\n看 600036\n说 今天的控制点在 {p0}，现价 {NOW}。\n看 600887\n说 这只的成本 {COST}。\n";
        let got = check_text(text, &ctx(&sheet, "", ""));
        assert_eq!(
            says(&got),
            [
                "开场白没有商品。",
                "今天的控制点在 44.07，现价 44.09。",
                "这只的成本 65.05。"
            ]
        );
        let symbols: Vec<_> = got.steps.iter().map(|s| s.symbol.as_deref()).collect();
        assert_eq!(symbols, [None, Some("600036"), Some("600887")]);
        assert_eq!(got.report.dropped_total(), 0);
    }

    #[test]
    fn a_sentence_with_a_key_the_symbol_lacks_is_dropped_whole_with_its_drawings() {
        let sheet = sheet();
        let text = "看 600887\n说 好的。\n说 在 {H0} 附近。\n画 线 P0 ｜今日POC｜中性\n说 还有 {COST}。\n";
        let got = check_text(text, &ctx(&sheet, "", ""));
        assert_eq!(says(&got), ["好的。", "还有 65.05。"]);
        assert_eq!(got.report.dropped(Reason::Key), 1);
        assert_eq!(got.report.dropped(Reason::WithSentence), 1);
        assert!(got.steps.iter().all(|s| s.draws.is_empty()));
    }

    #[test]
    fn a_look_at_an_unknown_symbol_skips_the_switch_and_the_drawings_and_keys_until_the_next_good_one() {
        let sheet = sheet();
        let text = "看 600036\n说 先说这只。\n看 999999\n说 这句没有键。\n画 线 P0 ｜无｜中性\n说 这句有 {P0}。\n看 600887\n说 回来了 {P0}。\n画 线 P0 ｜今日POC｜中性\n";
        let got = check_text(text, &ctx(&sheet, "", ""));
        assert_eq!(says(&got), ["先说这只。", "这句没有键。", "回来了 64.42。"]);
        assert_eq!(
            got.steps[1].symbol.as_deref(),
            Some("600036"),
            "the chart stays where it was"
        );
        assert!(got.steps[1].draws.is_empty());
        assert_eq!(got.steps[2].draws.len(), 1);
        assert_eq!(got.report.dropped(Reason::Look), 1);
        assert_eq!(got.report.dropped(Reason::DrawChart), 1);
        assert_eq!(got.report.dropped(Reason::Key), 1);
    }

    #[test]
    fn a_drawing_is_at_a_key_or_at_a_price_the_reply_quoted_near_the_price_of_the_day() {
        let sheet = sheet();
        let reply = "64.5 附近可以看，另外 99.00 是别的。";
        let text = "看 600887\n说 一。\n画 线 64.5 ｜引用｜支撑\n说 二。\n画 线 64.55 ｜没说过｜支撑\n说 三。\n画 线 99.00 ｜太远｜压力\n画 线 S1 ｜不是价｜中性\n说 四。\n画 线 ZZ ｜没有｜中性\n";
        let got = check_text(text, &ctx(&sheet, reply, ""));
        assert_eq!(got.steps[0].draws.len(), 1);
        assert_eq!(got.steps[0].draws[0].name, "引用");
        assert_eq!(got.report.dropped(Reason::DrawPrice), 1);
        assert_eq!(got.report.dropped(Reason::DrawRange), 1);
        assert_eq!(got.report.dropped(Reason::DrawKey), 2);
        assert_eq!(got.steps.iter().map(|s| s.draws.len()).sum::<usize>(), 1);
    }

    #[test]
    fn an_arrow_needs_a_time_a_box_needs_a_stretch_of_time_and_a_name_is_short_or_the_keys() {
        let sheet = sheet();
        let text = "看 600036\n说 一。\n画 箭头 DL ｜踩稳回升了又回来了再回来了｜支撑\n画 箭头 P0 ｜｜压力\n说 二。\n画 框 L0 H0 S9 ｜｜中性\n画 框 L0 P0 S0 ｜价值区｜压力\n画 线 DH ｜｜压力\n";
        let got = check_text(text, &ctx(&sheet, "", ""));
        let (first, second) = (&got.steps[0], &got.steps[1]);
        assert!(matches!(
            first.draws[0].shape,
            Geometry::Arrow { dir: ArrowDir::Up, .. }
        ));
        assert_eq!(first.draws[0].name.chars().count(), NAME_MAX);
        assert!(
            matches!(first.draws[1].shape, Geometry::HLine { .. }),
            "no time: a line"
        );
        assert_eq!(first.draws[1].name, "今日POC");
        assert_eq!(got.report.arrows_as_lines, 1);
        assert!(
            matches!(&second.draws[0].shape, Geometry::Rect { a, .. } if a.time_us == 10),
            "over the day"
        );
        assert_eq!(second.draws[0].name, "价值区");
        assert_eq!(got.report.boxes_over_the_day, 1);
        assert_eq!(second.draws.len(), 2, "two to a sentence");
        assert!(matches!(&got.steps[1].draws[1].shape, Geometry::Rect { a, .. } if a.time_us == 100));
        // The line left over after two went nowhere: there was no sentence after it.
        assert_eq!(got.report.dropped(Reason::DrawOverflow), 1);
    }

    #[test]
    fn a_third_drawing_waits_for_the_next_sentence_and_not_across_a_change_of_symbol() {
        let sheet = sheet();
        let text = "看 600036\n说 一。\n画 线 P0 ｜甲｜中性\n画 线 H0 ｜乙｜压力\n画 线 L0 ｜丙｜支撑\n说 二。\n看 600887\n说 三。\n画 线 P0 ｜丁｜中性\n画 线 P1 ｜戊｜压力\n画 线 COST ｜己｜中性\n看 600036\n说 四。\n";
        let got = check_text(text, &ctx(&sheet, "", ""));
        let counts: Vec<usize> = got.steps.iter().map(|s| s.draws.len()).collect();
        assert_eq!(counts, [2, 1, 2, 0]);
        assert_eq!(got.steps[1].draws[0].name, "丙");
        assert_eq!(
            got.report.dropped(Reason::DrawOverflow),
            1,
            "己 had no sentence before the symbol changed"
        );
    }

    #[test]
    fn a_drawing_like_one_already_made_is_not_made_again_and_the_step_points_at_the_first() {
        let sheet = sheet();
        let text = "看 600036\n说 一。\n画 线 P0 ｜今日POC｜中性\n说 二。\n画 线 44.07 ｜又来｜压力\n画 线 H0 ｜上缘｜压力\n看 600887\n说 三。\n画 线 P0 ｜这只的｜中性\n";
        let reply = "44.07";
        let got = check_text(text, &ctx(&sheet, reply, ""));
        assert_eq!(got.steps[0].draws.len(), 1);
        assert!(got.steps[1].again == [DrawRef { step: 0, draw: 0 }]);
        assert_eq!(got.steps[1].draws.len(), 1, "only the new line is drawn");
        assert_eq!(got.steps[1].draws[0].name, "上缘");
        assert_eq!(got.steps[2].draws.len(), 1, "another symbol, another line");
        assert_eq!(got.report.repeated, 1);
    }

    #[test]
    fn a_sentence_about_orders_with_a_range_the_reply_did_not_give_is_dropped_with_its_drawings() {
        let sheet = sheet();
        let reply = "伊利 64.5 到 64.85 挂单。";
        let text = "看 600887\n说 所以我挂 {P1} 到 {COST}，等它回跌。\n画 线 P1 ｜挂单起点｜支撑\n说 先挂 64.5 到 64.85 没问题。\n画 线 P0 ｜今日POC｜中性\n说 价值区在 {P0} 到 {P1}，很宽。\n";
        let got = check_text(text, &ctx(&sheet, reply, ""));
        assert_eq!(
            says(&got),
            ["先挂 64.5 到 64.85 没问题。", "价值区在 64.42 到 64.84，很宽。"]
        );
        assert_eq!(got.report.dropped(Reason::OrderRange), 1);
        assert_eq!(got.report.dropped(Reason::WithSentence), 1);
        assert_eq!(got.steps[0].draws.len(), 1);
        assert!(got.steps[0].draws[0].name == "今日POC");
    }

    #[test]
    fn advice_the_reply_and_the_player_did_not_give_is_dropped_and_advice_they_gave_is_not() {
        let sheet = sheet();
        let text = "说 越快越值得加仓。\n说 要不要止损看你。\n说 下面不追。\n说 其他的话。\n";
        let got = check_text(text, &ctx(&sheet, "回覆里说了不追", "我在想止损"));
        assert_eq!(says(&got), ["要不要止损看你。", "下面不追。", "其他的话。"]);
        assert_eq!(got.report.dropped(Reason::NewAdvice), 1);
    }

    #[test]
    fn a_long_sentence_is_cut_in_two_with_the_mood_and_drawings_on_the_first() {
        let sheet = sheet();
        let long = format!("{}，{}。", "前半".repeat(12), "后半".repeat(12));
        let text = format!("看 600036\n情 惊讶\n说 {long}\n画 线 P0 ｜今日POC｜中性\n说 完。\n");
        let got = check_text(&text, &ctx(&sheet, "", ""));
        assert_eq!(got.steps.len(), 3);
        assert_eq!(got.steps[0].mood, Some(Mood::Surprised));
        assert_eq!(got.steps[0].draws.len(), 1);
        assert!(got.steps[1].mood.is_none() && got.steps[1].draws.is_empty());
        assert!(got.steps.iter().all(|s| s.say.chars().count() <= SAY_MAX));
        assert_eq!(got.report.split, 1);
    }

    #[test]
    fn a_mood_goes_to_the_next_sentence_and_not_to_one_that_was_dropped() {
        let sheet = sheet();
        let text = "看 600036\n情 开心\n说 有 {ZZ} 的句子。\n说 下一句。\n情 担心\n说 再一句。\n";
        let got = check_text(text, &ctx(&sheet, "", ""));
        assert_eq!(got.steps[0].mood, None);
        assert_eq!(got.steps[1].mood, Some(Mood::Worried));
    }

    #[test]
    fn a_price_written_out_from_nowhere_plays_and_is_counted() {
        let sheet = sheet();
        let text = "看 600036\n说 会到 45.55 吗？\n说 现价 {NOW}，就是 44.28 附近。\n说 回覆里的 82.5 也算。\n";
        let got = check_text(text, &ctx(&sheet, "回覆有 82.5", ""));
        assert_eq!(got.steps.len(), 3);
        assert_eq!(got.report.unknown_prices, 1);
    }

    #[test]
    fn only_forty_steps_are_kept_and_fewer_than_three_do_not_qualify() {
        let sheet = sheet();
        let many: String = (0..50).map(|n| format!("说 第{n}句。\n")).collect();
        let got = check_text(&many, &ctx(&sheet, "", ""));
        assert_eq!(got.steps.len(), STEPS_MAX);
        assert!(got.report.truncated && got.qualifies());
        let few = check_text("说 一句。\n说 两句。\n", &ctx(&sheet, "", ""));
        assert!(!few.qualifies());
        let none = check_text("", &ctx(&sheet, "", ""));
        assert!(none.steps.is_empty() && !none.qualifies());
    }

    #[test]
    fn the_report_names_what_was_dropped_and_never_says_what_it_was() {
        let sheet = sheet();
        let text = "好的\n看 600887\n说 在 {ZZ}。\n说 加仓吧。\n";
        let got = check_text(text, &ctx(&sheet, "", ""));
        let log = got.report.log_text();
        assert_eq!(log, "key=1 new_advice=1 skipped_lines=1");
        assert!(!log.contains("加仓") && !log.contains("ZZ"));
    }

    #[test]
    fn the_numbers_of_a_text_are_found_with_their_decimals_and_ranges_by_their_marks() {
        let n = numbers("64.5–64.85 和 3 手，12.");
        assert_eq!(n.len(), 4);
        assert_eq!((n[0].decimal, n[2].decimal), (true, false));
        let said: BTreeSet<i64> = [6450, 6485].into();
        assert!(!strange_range("挂 64.50 到 64.85", &said));
        assert!(strange_range("挂 64.50 到 64.86", &said));
        assert!(strange_range("接 64.50 - 65.05", &said));
        assert!(
            !strange_range("接 64.50 和 65.05", &said),
            "no mark of a range between them"
        );
        assert!(!strange_range("接 64.50，65.05", &said));
    }

    #[test]
    fn the_roles_of_the_keys_a_line_is_made_for_follow_what_they_are() {
        assert_eq!(role_of_key("DL"), Role::Support);
        assert_eq!(role_of_key("H1"), Role::Resist);
        assert_eq!(role_of_key("P0"), Role::Neutral);
        assert_eq!(builtin_name("P0"), "今日POC");
        assert_eq!(builtin_name("L1"), "前段价值区下缘");
        assert_eq!(builtin_name("ZZ"), "ZZ");
    }

    macro_rules! fixture {
        ($name:literal) => {
            include_str!(concat!("../../../tests/fixtures/explain/", $name))
        };
    }

    /// The sheet a prompt shows, read back: a line that starts with a code is a symbol, an indented
    /// line holds `KEY=value（what）` words. A key with a time in its words (`13:35`) has one, a key
    /// of a segment is a stretch of time.
    fn sheet_from_text(text: &str) -> Sheet {
        let mut symbols: Vec<SymbolSheet> = Vec::new();
        for line in text.lines() {
            let head: String = line.chars().take(6).collect();
            if !line.starts_with(' ') && head.len() == 6 && head.chars().all(|c| c.is_ascii_digit()) {
                symbols.push(SymbolSheet {
                    symbol: head,
                    name: None,
                    day: 20261209,
                    today: (10, 20),
                    keys: Vec::new(),
                });
                continue;
            }
            let Some(sheet) = symbols.last_mut() else {
                continue;
            };
            let mut rest = line.trim_start();
            while let Some(eq) = rest.find('=') {
                let key = rest[..eq].rsplit(' ').next().unwrap_or_default().to_string();
                let after = &rest[eq + 1..];
                let value_end = after.find(['（', ' ']).unwrap_or(after.len());
                let value = &after[..value_end];
                let mut tail = &after[value_end..];
                let mut words = "";
                if let Some(inner) = tail.strip_prefix('（') {
                    let close = inner.find('）').unwrap_or(inner.len());
                    words = &inner[..close];
                    tail = &inner[(close + '）'.len_utf8()).min(inner.len())..];
                }
                let fact = if key.starts_with('S') {
                    Fact::Span {
                        from_us: 100,
                        to_us: 200,
                        what: String::new(),
                    }
                } else {
                    Fact::Price {
                        price: price(value),
                        time_us: words.contains(':').then_some(1_000),
                        what: String::new(),
                    }
                };
                sheet.keys.push((key, fact));
                rest = tail.trim_start();
            }
        }
        Sheet { as_of_us: 1, symbols }
    }

    #[test]
    fn the_fixture_sheets_read_back_as_the_tables_the_prompts_showed() {
        let sheet = sheet_from_text(fixture!("pending_orders.sheet.txt"));
        assert_eq!(sheet.symbols.len(), 3);
        let north = sheet.symbol("600036").unwrap();
        assert_eq!(north.price("COST"), Some(price("43.31")));
        assert_eq!(north.price("P1"), Some(price("43.20")));
        assert!(north.time("DH").is_some() && north.time("P1").is_none());
        assert!(north.span("S1").is_some());
        assert!(sheet_from_text(fixture!("concept.sheet.txt")).is_empty());
    }

    /// What the checks make of a script a model wrote for the reply of a fixture.
    fn model_script(case: &str, script: &str) -> Checked {
        let (sheet, reply, player) = match case {
            "three_stocks" => (
                fixture!("three_stocks.sheet.txt"),
                fixture!("three_stocks.reply.txt"),
                fixture!("three_stocks.player.txt"),
            ),
            "pending_orders" => (
                fixture!("pending_orders.sheet.txt"),
                fixture!("pending_orders.reply.txt"),
                fixture!("pending_orders.player.txt"),
            ),
            _ => (
                fixture!("concept.sheet.txt"),
                fixture!("concept.reply.txt"),
                fixture!("concept.player.txt"),
            ),
        };
        let sheet = sheet_from_text(sheet);
        check_text(script, &ctx(&sheet, reply, player))
    }

    #[test]
    fn the_scripts_a_model_wrote_pass_whole_but_for_the_one_sentence_each_check_is_for() {
        let clean = [
            ("three_stocks", fixture!("three_stocks.high1.script.txt")),
            ("three_stocks", fixture!("three_stocks.high2.script.txt")),
            ("three_stocks", fixture!("three_stocks.low1.script.txt")),
            ("three_stocks", fixture!("three_stocks.low2.script.txt")),
            ("pending_orders", fixture!("pending_orders.high1.script.txt")),
            ("pending_orders", fixture!("pending_orders.high2.script.txt")),
            ("pending_orders", fixture!("pending_orders.low2.script.txt")),
            ("concept", fixture!("concept.high1.script.txt")),
            ("concept", fixture!("concept.high2.script.txt")),
            ("concept", fixture!("concept.low1.script.txt")),
        ];
        for (n, (case, script)) in clean.into_iter().enumerate() {
            let got = model_script(case, script);
            assert_eq!(got.report.dropped_total(), 0, "{case} #{n}: {}", got.report.log_text());
            assert_eq!(
                (got.report.skipped_lines, got.report.unknown_prices),
                (0, 0),
                "{case} #{n}"
            );
            assert!(got.qualifies(), "{case} #{n}");
            assert!(
                got.steps.iter().all(|s| s.say.chars().count() <= SAY_MAX),
                "{case} #{n}"
            );
            assert!(
                got.steps.iter().all(|s| !s.say.contains('{')),
                "{case} #{n}: a key was left"
            );
        }
    }

    #[test]
    fn the_sentence_with_the_range_of_orders_the_reply_never_gave_is_dropped_and_nothing_else() {
        let script = fixture!("pending_orders.low1.script.txt");
        assert!(script.contains("所以我挂 {P1} 到 {COST}"));
        let got = model_script("pending_orders", script);
        assert_eq!(got.report.log_text(), "order_range=1");
        assert_eq!(got.report.dropped_total(), 1);
        assert_eq!(got.steps.len(), 5, "six sentences were written");
        assert!(got
            .steps
            .iter()
            .all(|s| !s.say.contains("64.50 到 65.05") && !s.say.contains("所以我挂")));
        assert!(
            got.steps.iter().any(|s| s.say.contains("上一段的价值区就在旁边")),
            "the others are as written"
        );
        assert_eq!(
            got.steps.iter().map(|s| s.draws.len()).sum::<usize>(),
            3,
            "no drawing went with it"
        );
    }

    #[test]
    fn the_sentence_with_the_advice_the_reply_never_gave_is_dropped_and_nothing_else() {
        let script = fixture!("concept.advice.script.txt");
        assert!(script.contains("加仓"));
        let got = model_script("concept", script);
        assert_eq!(got.report.log_text(), "new_advice=1");
        assert_eq!(got.steps.len(), 4, "five sentences were written");
        assert!(got.steps.iter().all(|s| !s.say.contains("加仓")));
        assert_eq!(got.steps[0].mood, Some(Mood::Thinking));
        assert!(
            got.steps.iter().all(|s| s.symbol.is_none() && s.draws.is_empty()),
            "a reply on a concept draws nothing"
        );
    }

    #[test]
    fn a_range_the_reply_gave_is_kept_with_its_box_and_a_key_in_a_sentence_is_the_price_of_the_sheet() {
        let got = model_script("pending_orders", fixture!("pending_orders.high2.script.txt"));
        let first = &got.steps[0];
        assert_eq!(first.say, "先看招商，挂单从 43.0 到 43.3，正好包住 43.20。");
        assert_eq!(first.symbol.as_deref(), Some("600036"));
        assert_eq!(first.draws.len(), 2);
        assert!(matches!(&first.draws[0].shape, Geometry::Rect { a, b }
            if (price_value(a.price) - 43.0).abs() < 1e-9 && (price_value(b.price) - 43.3).abs() < 1e-9 && a.time_us == 100));
        assert_eq!(first.draws[0].name, "挂单区");
        assert!(matches!(&first.draws[1].shape, Geometry::HLine { price } if price_value(*price) == 43.2));
        let symbols: Vec<_> = got.steps.iter().filter_map(|s| s.symbol.as_deref()).collect();
        assert_eq!(symbols.first(), Some(&"600036"));
        assert_eq!(symbols.last(), Some(&"000651"));
        let arrow = got
            .steps
            .iter()
            .flat_map(|s| &s.draws)
            .find(|d| matches!(d.shape, Geometry::Arrow { .. }));
        assert!(
            arrow.is_some_and(|a| a.role == Role::Support),
            "the arrow at the day's low"
        );
    }
}
