//! Puts every price a sentence says on the chart.
//!
//! A player who hears a price looks for it on the chart, so a sentence that says one always has
//! something there to look at, whatever the script drew. The sentences are read in the order they are
//! played:
//!
//! - a price that is on the chart by then is pointed at again and drawn stronger; a price at the edge
//!   of a box is that box, unless the words call the price a level of its own (POC, 价值区上缘, ...);
//! - a price the script draws with a later sentence is drawn with the first one that says it, and
//!   pointed at again where the script had it;
//! - any other price gets a drawing of its own: a box for a range ("10.2 到 10.5"), an arrow at the
//!   bar for a high or a low that is told as something that happened (冲到, 探到, ...), else a line.
//!   A point of control at the end of a range has its line besides the box.
//!
//! A price is a key of the symbol's sheet, or a number of the reply or of the player's line near the
//! price of the day. The price of the day itself gets nothing unless the words make a level of it,
//! percentages, volumes and times of day are no prices, and a line that was on the chart before the
//! explanation is not drawn over. A drawing is named by the words around the price, in the sentence
//! first and in the reply after it, else by its key. A sentence makes at most [`MARKS_PER_STEP`]
//! drawings and a symbol gets at most [`MARKS_PER_SYMBOL`]; what the script itself drew is always
//! kept. Pure.

use std::collections::BTreeSet;

use kunlun_client::Price;
use kunlun_trading_app::model::chart_objects::{price_value, Anchor, ArrowDir, Geometry};

use super::check::{builtin_name, cents, numbers, price_cents, role_of_key, Found, NEAR, RANGE_MARKS};
use super::sheet::{Fact, Sheet, SymbolSheet};
use super::{DrawRef, Planned, Role, Step, NAME_MAX};

/// The most drawings that come with one sentence.
pub const MARKS_PER_STEP: usize = 3;
/// The most drawings one symbol gets.
pub const MARKS_PER_SYMBOL: usize = 8;
/// How near the last price a price must be, as a share of it, for a symbol without a sheet.
const NEAR_LAST: f64 = 0.10;
/// Two prices no farther apart than this share of them are one line: their names would cover each
/// other.
const SAME: f64 = 0.0005;
/// The smallest number without decimals that can be a price.
const WHOLE_MIN: f64 = 100.0;
/// What follows a number with decimals that is no price.
const UNITS: [char; 7] = ['%', '％', '万', '亿', '倍', 'R', 'r'];
/// What else follows a number without decimals that is no price.
const WHOLE_UNITS: [char; 16] = [
    '股', '手', '点', '天', '根', '个', '笔', '次', '年', '月', '日', '档', '分', '字', '只', '秒',
];
/// What ends a clause.
const BREAKS: [char; 12] = ['，', '。', '；', '：', '！', '？', '、', '（', '）', '(', ')', '\n'];

/// What the sentences are held against.
#[derive(Debug, Clone, Copy)]
pub struct Facts<'a> {
    /// The sheets of the symbols, as of the reply
    pub sheet: &'a Sheet,
    /// The reply being explained
    pub reply: &'a str,
    /// The player's line it answers; empty when she spoke first
    pub player: &'a str,
    /// The last price of the symbols that have bars
    pub last_prices: &'a [(String, Price)],
}

/// Words that call a price by name.
struct Level {
    words: &'static [&'static str],
    name: &'static str,
    role: Role,
    /// Whether it belongs to a segment of the profile, whose name says which segment
    segment: bool,
}

const fn level(words: &'static [&'static str], name: &'static str, role: Role, segment: bool) -> Level {
    Level {
        words,
        name,
        role,
        segment,
    }
}

/// The names of levels.
const LEVELS: [Level; 13] = [
    level(&["POC", "poc", "控制点"], "POC", Role::Neutral, true),
    level(&["VAH", "价值区上"], "价值区上缘", Role::Resist, true),
    level(&["VAL", "价值区下"], "价值区下缘", Role::Support, true),
    level(&["昨收"], "昨收", Role::Neutral, false),
    level(&["昨高", "昨天高点"], "昨高", Role::Resist, false),
    level(&["昨低", "昨天低点"], "昨低", Role::Support, false),
    level(&["今开", "开盘价"], "今开", Role::Neutral, false),
    level(&["前高"], "前高", Role::Resist, false),
    level(&["前低"], "前低", Role::Support, false),
    level(&["成本"], "持仓成本", Role::Neutral, false),
    level(&["挂单", "挂着"], "挂单", Role::Neutral, false),
    level(&["涨停"], "涨停价", Role::Resist, false),
    level(&["跌停"], "跌停价", Role::Support, false),
];

/// Words that say which segment of the profile a level belongs to, with what its name begins with.
const SEGMENTS: [(&[&str], &str); 4] = [
    (&["历史"], "历史"),
    (&["昨"], "昨日"),
    (&["前一段", "上一段", "前段"], "前段"),
    (&["发展中", "developing", "今天", "今日"], "今日"),
];

/// Words that say what a price is for. A longer word stands before one it holds.
const PLACES: [(&[&str], &str, Role); 9] = [
    (
        &["没站稳", "没站上", "站不稳", "站不上", "没突破", "冲不过", "过不去"],
        "压力位",
        Role::Resist,
    ),
    (
        &["压力", "抛压", "卖压", "阻力", "头顶", "压在", "压着"],
        "压力位",
        Role::Resist,
    ),
    (&["支撑", "托住", "托底"], "支撑位", Role::Support),
    (
        &["站上", "站稳", "突破", "冲破", "站回", "收复"],
        "突破确认",
        Role::Resist,
    ),
    (
        &["跌破", "失守", "守住", "守不住", "撑住", "破位", "防守"],
        "防守位",
        Role::Support,
    ),
    (&["回踩", "踩回", "回落", "回撤"], "回踩位", Role::Support),
    (&["上沿", "上缘"], "区间上沿", Role::Resist),
    (&["下沿", "下缘"], "区间下沿", Role::Support),
    (&["下方", "下面", "往下", "底下"], "支撑位", Role::Support),
];

/// Words that tell a high or a low as something that happened.
const EVENTS: [&str; 14] = [
    "拉到", "冲到", "冲高", "冲上", "急拉", "摸到", "探到", "杀到", "打到", "试到", "跌到", "砸到", "最高", "最低",
];
/// What a price is called that nothing names.
const NAMELESS: &str = "关键价位";

/// A price said in a text.
#[derive(Debug, Clone)]
struct Quoted<'a> {
    price: Price,
    /// The keys of the sheet that have this price
    keys: Vec<&'a str>,
    start: usize,
    end: usize,
}

/// What a sentence says that can be on the chart.
#[derive(Debug, Clone)]
enum Mention<'a> {
    Price(Quoted<'a>),
    Range(Quoted<'a>, Quoted<'a>),
}

/// A drawing on its way to the chart.
struct Mark {
    symbol: Option<String>,
    planned: Planned,
    /// Where the script had it
    home: Option<DrawRef>,
    /// Where it is made
    placed: Option<DrawRef>,
}

/// How a drawing shows a price.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shows {
    /// It is at the price
    At,
    /// The price is an edge of the box
    Edge,
}

/// Whether the number `n` of `text` reads as a price: not a percentage, a volume, a time of day, a
/// date or a code.
fn reads_as_price(text: &str, n: &Found) -> bool {
    let next = text[n.end..].trim_start().chars().next();
    if next.is_some_and(|c| UNITS.contains(&c)) {
        return false;
    }
    if n.decimal {
        return true;
    }
    let joined = |c: char| c.is_ascii_alphanumeric() || matches!(c, ':' | '-' | '/' | '.');
    n.value >= WHOLE_MIN
        && !next.is_some_and(|c| WHOLE_UNITS.contains(&c))
        && !text[..n.start].chars().next_back().is_some_and(joined)
        && !text[n.end..].chars().next().is_some_and(joined)
}

/// How many different prices `text` quotes.
pub fn quoted_prices(text: &str) -> usize {
    numbers(text)
        .iter()
        .filter(|n| n.decimal && reads_as_price(text, n))
        .map(|n| cents(n.value))
        .collect::<BTreeSet<_>>()
        .len()
}

/// The clause of `text` that holds the bytes `start..end`, and where they are in it.
fn clause_of(text: &str, start: usize, end: usize) -> (&str, (usize, usize)) {
    let from = text[..start]
        .char_indices()
        .rev()
        .find(|(_, c)| BREAKS.contains(c))
        .map_or(0, |(i, c)| i + c.len_utf8());
    let to = text[end..].find(BREAKS).map_or(text.len(), |i| end + i);
    (&text[from..to], (start - from, end - from))
}

/// How many bytes `word` stands from the place `at` in `clause`, where it is nearest; a word after
/// the place counts as a little farther than one before it.
fn distance(clause: &str, at: (usize, usize), word: &str) -> Option<usize> {
    clause
        .match_indices(word)
        .filter_map(|(i, _)| {
            if i + word.len() <= at.0 {
                Some(2 * (at.0 - i - word.len()))
            } else if i >= at.1 {
                Some(2 * (i - at.1) + 1)
            } else {
                None
            }
        })
        .min()
}

/// The entry of `entries` with a word nearest to `at`; the first one when two are as near.
fn nearest<'t, T>(
    clause: &str,
    at: (usize, usize),
    entries: &'t [T],
    words: impl Fn(&T) -> &'static [&'static str],
) -> Option<&'t T> {
    let mut best: Option<(usize, &T)> = None;
    for entry in entries {
        let near = words(entry).iter().filter_map(|w| distance(clause, at, w)).min();
        if let Some(near) = near {
            if best.is_none_or(|(d, _)| near < d) {
                best = Some((near, entry));
            }
        }
    }
    best.map(|(_, entry)| entry)
}

/// The places where the reply says one of `prices`, each as its clause.
fn clauses_in_reply<'r>(reply: &'r str, prices: &[i64]) -> Vec<(&'r str, (usize, usize))> {
    numbers(reply)
        .iter()
        .filter(|n| prices.contains(&cents(n.value)) && reads_as_price(reply, n))
        .map(|n| clause_of(reply, n.start, n.end))
        .collect()
}

/// What the words around a price call it.
#[derive(Debug, Clone, PartialEq)]
struct Called {
    name: String,
    role: Role,
    /// The name belongs to the profile and does not say to which of its segments
    vague: bool,
}

/// The level a clause names at `at`.
fn level_in(clause: &str, at: (usize, usize)) -> Option<Called> {
    let level = nearest(clause, at, &LEVELS, |l| l.words)?;
    let segment = level.segment.then(|| {
        SEGMENTS
            .iter()
            .find(|(words, _)| words.iter().any(|w| clause.contains(w)))
            .map_or("", |(_, name)| *name)
    });
    Some(Called {
        name: format!("{}{}", segment.unwrap_or(""), level.name),
        role: level.role,
        vague: segment == Some(""),
    })
}

/// What a clause says the price at `at` is for.
fn place_in(clause: &str, at: (usize, usize)) -> Option<(&'static str, Role)> {
    nearest(clause, at, &PLACES, |p| p.0).map(|p| (p.1, p.2))
}

/// The first answer of `ask` for the clause of the sentence, then for those of the reply.
fn first_of<T>(
    here: (&str, (usize, usize)),
    reply: &[(&str, (usize, usize))],
    ask: impl Fn(&str, (usize, usize)) -> Option<T>,
) -> Option<T> {
    ask(here.0, here.1).or_else(|| reply.iter().find_map(|(clause, at)| ask(clause, *at)))
}

/// What the prices of one symbol are looked up in.
struct Table<'a> {
    sheet: Option<&'a SymbolSheet>,
    last: Option<f64>,
    said: &'a BTreeSet<i64>,
    reply: &'a str,
}

impl<'a> Table<'a> {
    /// The price the number `n` of `say` is, with its keys; `None` when it is none of this symbol, or
    /// one that needs no drawing.
    fn quoted(&self, say: &str, n: &Found) -> Option<Quoted<'a>> {
        let value = cents(n.value);
        let written = || format!("{:.2}", n.value).parse::<Price>().ok();
        let near = |price: f64, share: f64| (n.value - price).abs() <= share * price;
        let quoted = |price: Price, keys: Vec<&'a str>| Quoted {
            price,
            keys,
            start: n.start,
            end: n.end,
        };
        let Some(sheet) = self.sheet else {
            let close = self.said.contains(&value) && near(self.last?, NEAR_LAST);
            return written().filter(|_| close).map(|price| quoted(price, Vec::new()));
        };
        let held: Vec<(&'a str, Price)> = sheet
            .keys
            .iter()
            .filter_map(|(key, fact)| match fact {
                Fact::Price { price, .. } if price_cents(*price) == value => Some((key.as_str(), *price)),
                _ => None,
            })
            .collect();
        let is_line = |key: &str| key.strip_prefix('D').is_some_and(|n| n.parse::<u32>().is_ok());
        if held.iter().any(|(key, _)| is_line(key)) {
            return None;
        }
        let keys: Vec<&'a str> = held.iter().map(|(key, _)| *key).filter(|key| *key != "NOW").collect();
        if keys.is_empty() && !held.is_empty() {
            let (clause, at) = clause_of(say, n.start, n.end);
            if level_in(clause, at).is_none() && place_in(clause, at).is_none() {
                return None;
            }
        }
        match held.first() {
            Some((_, price)) => Some(quoted(*price, keys)),
            None => {
                let now = sheet.now().map(price_value)?;
                let fits = self.said.contains(&value) && near(now, NEAR);
                written().filter(|_| fits).map(|price| quoted(price, keys))
            }
        }
    }

    /// The prices and the ranges `say` says, in order.
    fn mentions(&self, say: &str) -> Vec<Mention<'a>> {
        let quoted: Vec<Quoted<'a>> = numbers(say)
            .iter()
            .filter(|n| reads_as_price(say, n))
            .filter_map(|n| self.quoted(say, n))
            .collect();
        let mut out = Vec::new();
        let mut rest = quoted.into_iter().peekable();
        while let Some(first) = rest.next() {
            let ranges = |second: &Quoted<'a>| {
                self.sheet.is_some() && RANGE_MARKS.contains(&say[first.end..second.start].trim())
            };
            match rest.next_if(ranges) {
                Some(second) => {
                    let controls: Vec<Quoted<'a>> = [&first, &second]
                        .into_iter()
                        .filter(|q| self.is_control_point(say, q))
                        .cloned()
                        .collect();
                    out.push(Mention::Range(first, second));
                    out.extend(controls.into_iter().map(Mention::Price));
                }
                None => out.push(Mention::Price(first)),
            }
        }
        out
    }

    /// The level the words around `q` call it, in the sentence or in the reply.
    fn level_of(&self, say: &str, q: &Quoted<'_>) -> Option<Called> {
        let reply = clauses_in_reply(self.reply, &[price_cents(q.price)]);
        first_of(clause_of(say, q.start, q.end), &reply, level_in)
    }

    /// Whether `q` is a point of control, by its key or by the words around it.
    fn is_control_point(&self, say: &str, q: &Quoted<'_>) -> bool {
        q.keys.iter().any(|k| matches!(k.as_bytes(), [b'P', b'0'..=b'9']))
            || self
                .level_of(say, q)
                .is_some_and(|called| called.name.ends_with(LEVELS[0].name))
    }

    /// Whether the price is a level of its own, which the edge of a box does not show.
    fn is_level(&self, say: &str, q: &Quoted<'_>) -> bool {
        self.level_of(say, q).is_some() || self.is_control_point(say, q)
    }

    /// The drawing of a price that nothing shows yet.
    fn mark(&self, say: &str, q: &Quoted<'_>) -> Planned {
        let here = clause_of(say, q.start, q.end);
        if EVENTS.iter().any(|w| here.0.contains(w)) {
            let bar = q
                .keys
                .iter()
                .filter(|k| matches!(**k, "DH" | "DL" | "YH" | "YL"))
                .find_map(|k| self.sheet.and_then(|s| s.time(k)).map(|time_us| (*k, time_us)));
            if let Some((key, time_us)) = bar {
                let at = Anchor {
                    time_us,
                    price: q.price,
                };
                return Planned::arrow(at, ArrowDir::Down, &builtin_name(key), role_of_key(key));
            }
        }
        let reply = clauses_in_reply(self.reply, &[price_cents(q.price)]);
        let level = first_of(here, &reply, level_in);
        let place = first_of(here, &reply, place_in);
        // A key of the profile says more than a high or a low at the same price.
        let key = q
            .keys
            .iter()
            .find(|k| matches!(k.as_bytes(), [b'P' | b'H' | b'L', b'0'..=b'9']))
            .or_else(|| q.keys.first());
        let (name, role) = match (level, key) {
            (Some(called), _) if !called.vague => (called.name, called.role),
            (_, Some(key)) => (builtin_name(key), role_of_key(key)),
            (Some(called), None) => (called.name, called.role),
            (None, None) => {
                let (name, role) = place.unwrap_or((NAMELESS, Role::Neutral));
                (name.to_string(), role)
            }
        };
        // A level that is neither a support nor a resistance by itself is what the words make of it.
        let role = match (role, place) {
            (Role::Neutral, Some((_, role))) => role,
            (role, _) => role,
        };
        Planned::level(q.price, &cut(&name), role)
    }

    /// The box of a range that nothing shows yet, over the segment whose value area it is, else over
    /// the day.
    fn zone(&self, say: &str, a: &Quoted<'_>, b: &Quoted<'_>, sheet: &SymbolSheet) -> Planned {
        let segment = ["0", "1", "2"].into_iter().find(|n| {
            let has = |q: &Quoted<'_>, letter: &str| q.keys.iter().any(|k| *k == format!("{letter}{n}"));
            (has(a, "L") && has(b, "H")) || (has(a, "H") && has(b, "L"))
        });
        if let Some(times) = segment.and_then(|n| sheet.span(&format!("S{n}"))) {
            return Planned::zone((a.price, b.price), times, "价值区", Role::Neutral);
        }
        let reply = clauses_in_reply(self.reply, &[price_cents(a.price), price_cents(b.price)]);
        let here = clause_of(say, a.start, b.end);
        let ordered = first_of(here, &reply, |clause, _| clause.contains('挂').then_some(()));
        let (name, role) = match (ordered, first_of(here, &reply, place_in)) {
            (Some(()), _) => ("挂单区间", Role::Support),
            (None, Some((_, Role::Resist))) => ("压力带", Role::Resist),
            (None, Some((_, Role::Support))) => ("支撑带", Role::Support),
            _ => ("关键区间", Role::Neutral),
        };
        Planned::zone((a.price, b.price), sheet.today, name, role)
    }
}

fn cut(name: &str) -> String {
    name.chars().take(NAME_MAX).collect()
}

/// How `planned` shows `price`, if it does.
fn shows(planned: &Planned, price: Price) -> Option<Shows> {
    match &planned.shape {
        Geometry::HLine { price: at } => {
            let (at, price) = (price_value(*at), price_value(price));
            (price_cents_apart(at, price) <= SAME * 100.0 * at).then_some(Shows::At)
        }
        Geometry::Arrow { at, .. } => (price_cents(at.price) == price_cents(price)).then_some(Shows::At),
        Geometry::Rect { a, b } => [a, b]
            .iter()
            .any(|edge| price_cents(edge.price) == price_cents(price))
            .then_some(Shows::Edge),
        _ => None,
    }
}

/// How many cents two prices are apart.
fn price_cents_apart(a: f64, b: f64) -> f64 {
    (cents(a) - cents(b)).abs() as f64
}

/// Whether `planned` is the box between two prices.
fn is_zone_of(planned: &Planned, a: Price, b: Price) -> bool {
    let Geometry::Rect { a: from, b: to } = &planned.shape else {
        return false;
    };
    let sorted = |x: Price, y: Price| {
        let (x, y) = (price_cents(x), price_cents(y));
        (x.min(y), x.max(y))
    };
    sorted(from.price, to.price) == sorted(a, b)
}

/// The drawings of one explanation while its sentences are gone through.
struct Marks {
    all: Vec<Mark>,
}

impl Marks {
    /// The drawing of `symbol` that `fits`: one that is on the chart before one that is still to come.
    fn find(&self, symbol: &str, fits: impl Fn(&Planned) -> bool) -> Option<usize> {
        let of_symbol = |m: &&Mark| m.symbol.as_deref() == Some(symbol) && fits(&m.planned);
        let at = |placed: bool| {
            self.all
                .iter()
                .enumerate()
                .filter(|(_, m)| m.placed.is_some() == placed)
                .find(|(_, m)| of_symbol(m))
                .map(|(i, _)| i)
        };
        at(true).or_else(|| at(false))
    }

    /// What shows the mention already, or is drawn by the script later on.
    fn showing(&self, symbol: &str, mention: &Mention<'_>, named: bool) -> Option<usize> {
        match mention {
            Mention::Range(a, b) => self.find(symbol, |p| is_zone_of(p, a.price, b.price)),
            Mention::Price(q) => self.find(symbol, |p| shows(p, q.price) == Some(Shows::At)).or_else(|| {
                (!named)
                    .then(|| self.find(symbol, |p| shows(p, q.price) == Some(Shows::Edge)))
                    .flatten()
            }),
        }
    }

    fn room(&self, symbol: &str) -> bool {
        self.all.iter().filter(|m| m.symbol.as_deref() == Some(symbol)).count() < MARKS_PER_SYMBOL
    }
}

/// `steps` with a drawing for every price a sentence says, and how many were added to the script's
/// own.
pub fn annotate(steps: Vec<Step>, facts: &Facts<'_>) -> (Vec<Step>, usize) {
    let said: BTreeSet<i64> = numbers(facts.reply)
        .into_iter()
        .chain(numbers(facts.player))
        .map(|n| cents(n.value))
        .collect();
    let mut marks = Marks { all: Vec::new() };
    for (step, s) in steps.iter().enumerate() {
        for (draw, planned) in s.draws.iter().enumerate() {
            marks.all.push(Mark {
                symbol: s.symbol.clone(),
                planned: planned.clone(),
                home: Some(DrawRef { step, draw }),
                placed: None,
            });
        }
    }
    let scripted = marks.all.len();
    let mut out = Vec::with_capacity(steps.len());
    for (index, step) in steps.into_iter().enumerate() {
        let at_home = |m: &Mark, r: &DrawRef| m.home == Some(*r);
        // What the script drew here, and what it pointed at again.
        let mut made: Vec<usize> = Vec::new();
        let mut again: Vec<usize> = Vec::new();
        for (i, mark) in marks.all.iter().enumerate() {
            if mark.home.is_some_and(|h| h.step == index) {
                if mark.placed.is_some() {
                    again.push(i);
                } else {
                    made.push(i);
                }
            }
        }
        again.extend(
            step.again
                .iter()
                .filter_map(|r| marks.all.iter().position(|m| at_home(m, r))),
        );
        if let Some(symbol) = step.symbol.as_deref() {
            let table = Table {
                sheet: facts.sheet.symbol(symbol),
                last: facts
                    .last_prices
                    .iter()
                    .find(|(s, _)| s == symbol)
                    .map(|(_, p)| price_value(*p)),
                said: &said,
                reply: facts.reply,
            };
            for mention in table.mentions(&step.say) {
                let named = matches!(&mention, Mention::Price(q) if table.is_level(&step.say, q));
                if let Some(i) = marks.showing(symbol, &mention, named) {
                    if marks.all[i].placed.is_some() {
                        again.push(i);
                    } else if !made.contains(&i) && made.len() < MARKS_PER_STEP {
                        made.push(i);
                    }
                    continue;
                }
                if made.len() >= MARKS_PER_STEP || !marks.room(symbol) {
                    continue;
                }
                let planned = match (&mention, table.sheet) {
                    (Mention::Range(a, b), Some(sheet)) => table.zone(&step.say, a, b, sheet),
                    (Mention::Range(q, _) | Mention::Price(q), _) => table.mark(&step.say, q),
                };
                made.push(marks.all.len());
                marks.all.push(Mark {
                    symbol: Some(symbol.to_string()),
                    planned,
                    home: None,
                    placed: None,
                });
            }
        }
        let mut draws = Vec::with_capacity(made.len());
        for i in &made {
            marks.all[*i].placed = Some(DrawRef {
                step: index,
                draw: draws.len(),
            });
            draws.push(marks.all[*i].planned.clone());
        }
        let mut refs: Vec<DrawRef> = Vec::new();
        for i in again.into_iter().filter(|i| !made.contains(i)) {
            if let Some(placed) = marks.all[i].placed.filter(|p| !refs.contains(p)) {
                refs.push(placed);
            }
        }
        out.push(Step {
            draws,
            again: refs,
            ..step
        });
    }
    (out, marks.all.len() - scripted)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn price(text: &str) -> Price {
        text.parse().unwrap()
    }

    fn fact(p: &str, time_us: Option<i64>) -> Fact {
        Fact::Price {
            price: price(p),
            time_us,
            what: String::new(),
        }
    }

    /// 600036 at 44.48, its high 44.52 late in the day, the forming segment's value area 44.41 to
    /// 44.60, and a line the player has at 43.90.
    fn sheet() -> Sheet {
        Sheet {
            as_of_us: 1,
            symbols: vec![SymbolSheet {
                symbol: "600036".into(),
                name: None,
                day: 20261209,
                today: (100, 900),
                keys: vec![
                    ("NOW".into(), fact("44.48", None)),
                    ("DH".into(), fact("44.72", Some(800))),
                    ("DL".into(), fact("44.20", Some(300))),
                    (
                        "S0".into(),
                        Fact::Span {
                            from_us: 200,
                            to_us: 900,
                            what: String::new(),
                        },
                    ),
                    ("P0".into(), fact("44.55", None)),
                    ("H0".into(), fact("44.60", None)),
                    ("L0".into(), fact("44.41", None)),
                    ("D1".into(), fact("43.90", None)),
                ],
            }],
        }
    }

    const REPLY: &str = "招商银行今天窄幅横了一下午，尾盘偷袭拉到 44.72，收 44.48，涨 0.54%。\n\
        • 头顶 45.10-45.30 是压力带：历史最大量段的 POC 45.10 正好压在这里\n\
        • 尾盘放量但没站稳 45.30，说明上方抛压是真的\n\
        • 下方 44.41 是发展中 VAL，再往下 43.70\n\
        • 全天总成交才 594 万\n\
        要么等放量站上 46.00，要么回踩 44.41 缩量企稳再说。";

    fn says(text: &str) -> Step {
        Step {
            symbol: Some("600036".into()),
            ..Step::plain(text)
        }
    }

    fn run(steps: Vec<Step>) -> (Vec<Step>, usize) {
        let sheet = sheet();
        annotate(
            steps,
            &Facts {
                sheet: &sheet,
                reply: REPLY,
                player: "",
                last_prices: &[],
            },
        )
    }

    /// The names and the prices of what a step draws.
    fn drawn(step: &Step) -> Vec<String> {
        step.draws
            .iter()
            .map(|d| match &d.shape {
                Geometry::HLine { price } => format!("{} {price}", d.name),
                Geometry::Arrow { at, .. } => format!("{} ↑↓ {}", d.name, at.price),
                Geometry::Rect { a, b } => format!("{} {}~{}", d.name, a.price, b.price),
                other => panic!("{other:?}"),
            })
            .collect()
    }

    #[test]
    fn a_script_that_drew_two_things_gets_a_drawing_for_every_other_price_it_says() {
        let mut band = says("你看头顶这片，是今天的压力带。");
        band.draws = vec![Planned::zone(
            (price("45.10"), price("45.30")),
            (100, 900),
            "压力带",
            Role::Resist,
        )];
        let mut low = says("下面 44.41 是发展中价值区下沿，撑住才算稳。");
        low.draws = vec![Planned::level(price("44.41"), "发展中价值区下沿", Role::Support)];
        let (steps, added) = run(vec![
            says("先说结论，尾盘这波偷袭，别追。"),
            band,
            says("历史最大量段的 POC 在 45.10，正好压在这里。"),
            says("尾盘放量冲了一下，却没站稳 45.30，上方抛压是真的。"),
            low,
            says("接下来盯一件事，放量站上 46.00 才算数，不然等回踩 44.41 缩量企稳。"),
        ]);
        assert_eq!(added, 2);
        assert!(
            steps[0].draws.is_empty() && steps[0].again.is_empty(),
            "no price, nothing drawn"
        );
        assert_eq!(drawn(&steps[1]), ["压力带 45.10~45.30"]);
        assert_eq!(
            drawn(&steps[2]),
            ["历史POC 45.10"],
            "a level of its own, on the edge of the box"
        );
        assert_eq!(steps[2].draws[0].role, Role::Resist, "it is said to press from above");
        assert!(steps[3].draws.is_empty());
        assert_eq!(
            steps[3].again,
            [DrawRef { step: 1, draw: 0 }],
            "an edge of the box is the box"
        );
        assert_eq!(
            drawn(&steps[4]),
            ["发展中价值区下沿 44.41"],
            "the script's own stays as it is"
        );
        assert_eq!(drawn(&steps[5]), ["突破确认 46.00"]);
        assert_eq!(steps[5].again, [DrawRef { step: 4, draw: 0 }]);
    }

    #[test]
    fn a_price_is_drawn_with_the_first_sentence_that_says_it_under_the_name_the_script_gave_it() {
        let mut later = says("往下 44.41 是大家愿意接的地方。");
        later.draws = vec![Planned::level(price("44.41"), "接货的地方", Role::Support)];
        let mut last = says("这条线别忘了。");
        last.again = vec![DrawRef { step: 1, draw: 0 }];
        let (steps, added) = run(vec![says("先说结论，回踩 44.41 附近比较稳。"), later, last]);
        assert_eq!(added, 0);
        assert_eq!(drawn(&steps[0]), ["接货的地方 44.41"]);
        assert!(steps[1].draws.is_empty());
        let made = [DrawRef { step: 0, draw: 0 }];
        assert_eq!(steps[1].again, made, "pointed at where the script had it");
        assert_eq!(steps[2].again, made, "and what pointed at it still does");
    }

    #[test]
    fn a_price_is_named_by_the_words_around_it_in_the_sentence_then_in_the_reply_then_by_its_key() {
        for (say, want) in [
            ("今天的控制点在 44.55。", "今日POC 44.55"),
            ("44.55 这里大家都愿意成交。", "今日POC 44.55"),
            ("价值区上沿 44.60 还没过。", "今日价值区上缘 44.60"),
            ("45.10 上面一直有人卖。", "历史POC 45.10"),
            ("再往下看 43.70。", "支撑位 43.70"),
            ("跌破 43.70 就不要装没看见。", "防守位 43.70"),
            ("尾盘一下拉到 44.72。", "今高 ↑↓ 44.72"),
            ("44.72 是今天的高点。", "今高 44.72"),
            ("早上探到 44.20 就回来了。", "今低 ↑↓ 44.20"),
            ("守住 44.48 才有戏。", "防守位 44.48"),
        ] {
            let (steps, added) = run(vec![says(say)]);
            assert_eq!((drawn(&steps[0]), added), (vec![want.to_string()], 1), "{say}");
        }
        // Two prices of one clause each take the words next to them.
        let (steps, _) = run(vec![says("站上 46.00 或回踩 43.70 再说。")]);
        assert_eq!(drawn(&steps[0]), ["突破确认 46.00", "回踩位 43.70"]);
    }

    #[test]
    fn a_range_is_a_box_and_a_value_area_is_a_box_over_its_segment() {
        let (steps, _) = run(vec![
            says("头顶 45.10 到 45.30 都有人在卖。"),
            says("价值区在 44.41 到 44.60。"),
        ]);
        // The reply calls one end of it the point of control: that has its line as well.
        assert_eq!(drawn(&steps[0]), ["压力带 45.10~45.30", "历史POC 45.10"]);
        assert_eq!(drawn(&steps[1]), ["价值区 44.41~44.60"]);
        let times = |step: &Step| match &step.draws[0].shape {
            Geometry::Rect { a, b } => (a.time_us, b.time_us),
            other => panic!("{other:?}"),
        };
        assert_eq!(times(&steps[0]), (100, 900), "over the day");
        assert_eq!(times(&steps[1]), (200, 900), "over the segment");
    }

    #[test]
    fn what_is_no_price_to_look_for_gets_nothing() {
        for say in [
            "今天收 44.48，涨 0.54%。",
            "全天才 594 万，量比 44.5 倍都没有。",
            "从 09:45 到 14:30 都在横。",
            "你自己画的 43.90 那条线还在。",
            "有人说会到 47.77。",
            "它的代码是 600036。",
        ] {
            let (steps, added) = run(vec![says(say)]);
            assert_eq!((added, steps[0].draws.len()), (0, 0), "{say}");
        }
        // A sentence before the first symbol has no chart to draw on.
        let (steps, added) = run(vec![Step::plain("POC 在 45.10。")]);
        assert_eq!((added, steps[0].draws.len()), (0, 0));
    }

    #[test]
    fn a_symbol_gets_so_many_drawings_and_a_sentence_so_many_and_the_scripts_own_are_kept() {
        let reply = "看 44.10、44.30、44.90、45.40、45.70、46.10、46.40、46.80、47.10、47.40。";
        let sheet = sheet();
        let facts = Facts {
            sheet: &sheet,
            reply,
            player: "",
            last_prices: &[],
        };
        let own: Vec<Planned> = ["44.10", "44.30"]
            .iter()
            .map(|p| Planned::level(price(p), "我画的", Role::Neutral))
            .collect();
        let mut last = says("最后两条是我画的。");
        last.draws = own;
        let (steps, added) = annotate(
            vec![
                says("44.90、45.40、45.70 和 46.10 都看。"),
                says("46.40、46.80、47.10 和 47.40 也看。"),
                last,
            ],
            &facts,
        );
        assert_eq!(steps[0].draws.len(), MARKS_PER_STEP);
        let all: usize = steps.iter().map(|s| s.draws.len()).sum();
        assert_eq!((all, added), (MARKS_PER_SYMBOL, MARKS_PER_SYMBOL - 2));
        assert_eq!(steps[2].draws.len(), 2, "what the script drew is never left out");
        // Two prices a hair apart are one line.
        let reply = "看 45.10，也看 45.11。";
        let (steps, added) = annotate(vec![says("看 45.10，也看 45.11。")], &Facts { reply, ..facts });
        assert_eq!((added, steps[0].draws.len()), (1, 1));
    }

    #[test]
    fn a_symbol_without_a_sheet_gets_lines_near_its_last_price_and_whole_numbers_can_be_prices() {
        let sheet = Sheet::default();
        let last = [("600519".to_string(), price("1480.00"))];
        let reply = "贵州茅台站上 1500 才算，跌破 1462.5 就算了。买 1500 股不可能，2026 年再说，10.00 太远。";
        let facts = Facts {
            sheet: &sheet,
            reply,
            player: "",
            last_prices: &last,
        };
        let say = |text: &str| Step {
            symbol: Some("600519".into()),
            ..Step::plain(text)
        };
        let (steps, _) = annotate(
            vec![
                say("站上 1500 才算，跌破 1462.5 就算了。"),
                say("买 1500 股不可能，2026 年再说，10.00 太远。"),
            ],
            &facts,
        );
        assert_eq!(drawn(&steps[0]), ["突破确认 1500.00", "防守位 1462.50"]);
        assert!(steps[1].draws.is_empty() && steps[1].again.is_empty());
        let unknown = Facts {
            last_prices: &[],
            ..facts
        };
        let (steps, added) = annotate(vec![say("站上 1500 才算。")], &unknown);
        assert_eq!((added, steps[0].draws.len()), (0, 0), "no price of the day is known");
    }

    #[test]
    fn the_prices_of_a_reply_are_counted_once_each_and_without_what_is_no_price() {
        assert_eq!(quoted_prices(REPLY), 7);
        assert_eq!(quoted_prices("涨 0.54%，放量 1.5 倍，成交 3.2 亿。"), 0);
        assert_eq!(quoted_prices(""), 0);
    }
}
