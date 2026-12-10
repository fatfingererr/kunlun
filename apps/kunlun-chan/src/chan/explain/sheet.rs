//! The sheet of a symbol: every price a script may name, found from the bars as they were when the
//! reply was written.
//!
//! An explanation says why she said what she said then, so the sheet is made from the bars that
//! ended at or before the reply's time, never from today's: the day's open, high and low, the day
//! before's high and low and close, and the segments of the volume profile (the one forming, then the
//! two before it) with their point of control and value area. What the account holds and has
//! pending, and the lines on the chart, are given as they are now; they are not at a time. Each fact
//! has a key (`NOW`, `PC`, `DO`, `DH`, `DL`, `YH`, `YL`, `S0`/`P0`/`H0`/`L0`, `S1`.., `COST`, `O1`..,
//! `D1`..), and a fact that was a bar's has that bar's time, which is what an arrow needs. The sheet
//! is also written out as text for the prompt, prices without separators. When the bars at hand do
//! not reach back to the reply's day, the symbol has no sheet. Pure.

use chrono::{NaiveDateTime, Timelike};
use kunlun_client::{utc_to_market_local, BarItem, Market, Price};
use kunlun_trading_app::model::chart::{bar_day, ChartIndicators};
use kunlun_trading_app::model::input::cna_price;
use kunlun_trading_app::model::volume_profile::{Segment, VpParams};
use kunlun_trading_app::model::volume_tone::ToneParams;

/// The most pending orders and chart lines a sheet lists.
pub const LISTED_MAX: usize = 5;
/// The longest gap between the reply and the last bar before it for the bars to say anything about
/// the reply's day: a long weekend and a day more, in microseconds.
pub const STALE_US: i64 = 5 * 24 * 3_600 * 1_000_000;
/// The latest time of day by which the first bar of a day has ended for the day to be whole.
const OPENING_BY: (u32, u32) = (10, 0);
/// What the segments `S0`, `S1` and `S2` are called.
const SEGMENT_WORDS: [&str; 3] = ["正在形成的一段", "上一段", "再上一段"];

/// What a key stands for.
#[derive(Debug, Clone, PartialEq)]
pub enum Fact {
    /// A price, with the end of the bar it was at when there was one
    Price {
        /// The price
        price: Price,
        /// The end of the bar that made it, in UTC microseconds
        time_us: Option<i64>,
        /// What it is, in words
        what: String,
    },
    /// A stretch of time (a segment of the profile)
    Span {
        /// From, in UTC microseconds
        from_us: i64,
        /// To, in UTC microseconds; for the segment still forming, the last bar
        to_us: i64,
        /// What it is, in words
        what: String,
    },
}

/// The keys of one symbol.
#[derive(Debug, Clone, PartialEq)]
pub struct SymbolSheet {
    /// The code
    pub symbol: String,
    /// The short name, when known
    pub name: Option<String>,
    /// The trading day of the last bar, `YYYYMMDD`
    pub day: u32,
    /// The ends of the first and of the last bar of that day
    pub today: (i64, i64),
    /// The keys in the order they are listed
    pub keys: Vec<(String, Fact)>,
}

impl SymbolSheet {
    /// The fact of `key`, which is in capitals.
    pub fn fact(&self, key: &str) -> Option<&Fact> {
        self.keys.iter().find(|(k, _)| k == key).map(|(_, f)| f)
    }

    /// The price of `key`; `None` for a key that has none or is not there.
    pub fn price(&self, key: &str) -> Option<Price> {
        match self.fact(key)? {
            Fact::Price { price, .. } => Some(*price),
            Fact::Span { .. } => None,
        }
    }

    /// The time of the bar of `key`, for a key that has one.
    pub fn time(&self, key: &str) -> Option<i64> {
        match self.fact(key)? {
            Fact::Price { time_us, .. } => *time_us,
            Fact::Span { .. } => None,
        }
    }

    /// The stretch of time of `key`, for a segment.
    pub fn span(&self, key: &str) -> Option<(i64, i64)> {
        match self.fact(key)? {
            Fact::Span { from_us, to_us, .. } => Some((*from_us, *to_us)),
            Fact::Price { .. } => None,
        }
    }

    /// The price at the time of the reply.
    pub fn now(&self) -> Option<Price> {
        self.price("NOW")
    }

    /// Every price of the sheet.
    pub fn prices(&self) -> impl Iterator<Item = Price> + '_ {
        self.keys.iter().filter_map(|(_, f)| match f {
            Fact::Price { price, .. } => Some(*price),
            Fact::Span { .. } => None,
        })
    }
}

/// The sheets of the symbols an explanation may talk about, as of one time.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Sheet {
    /// The time of the reply, in microseconds
    pub as_of_us: u64,
    /// One sheet for each symbol that has bars to make one from
    pub symbols: Vec<SymbolSheet>,
}

impl Sheet {
    /// The sheet of `symbol`.
    pub fn symbol(&self, symbol: &str) -> Option<&SymbolSheet> {
        self.symbols.iter().find(|s| s.symbol == symbol)
    }

    /// Whether no symbol has a sheet.
    pub fn is_empty(&self) -> bool {
        self.symbols.is_empty()
    }
}

/// What the sheet of a symbol is made from.
#[derive(Debug, Clone, Copy)]
pub struct Inputs<'a> {
    /// The code
    pub symbol: &'a str,
    /// The short name
    pub name: Option<&'a str>,
    /// The bars of the symbol in ascending time, as far back as are at hand; the bars after the
    /// reply are left out here
    pub bars: &'a [BarItem],
    /// The settings of the volume profile the chart uses
    pub vp: &'a VpParams,
    /// The settings of the volume tones the chart uses
    pub tone: &'a ToneParams,
    /// The cost of the position now, when there is one
    pub cost: Option<Price>,
    /// The prices of the pending orders now
    pub orders: &'a [Price],
    /// The horizontal lines on the chart now, each with its name
    pub lines: &'a [(Price, String)],
}

/// Compares two prices of any scale.
fn cmp(a: Price, b: Price) -> std::cmp::Ordering {
    let scale = a.scale.max(b.scale);
    let up = |x: Price| i128::from(x.mantissa) * 10i128.pow(u32::from(scale - x.scale));
    up(a).cmp(&up(b))
}

fn local(us: i64) -> Option<NaiveDateTime> {
    utc_to_market_local(Market::CnA, us)
}

/// Whether the day whose first bar is `first` was whole: that bar ended by the usual opening.
fn opened_in_time(first: &BarItem) -> bool {
    local(first.bar_end_us).is_some_and(|t| (t.hour(), t.minute()) <= OPENING_BY)
}

fn price_fact(price: Price, time_us: Option<i64>, what: &str) -> Fact {
    Fact::Price {
        price,
        time_us,
        what: what.to_string(),
    }
}

/// The bar of `day` with the highest high (`high`) or the lowest low, the first one when several
/// have it; as a price and the end of the bar.
fn extreme(day: &[BarItem], high: bool) -> Option<(Price, i64)> {
    let mut best: Option<(Price, i64)> = None;
    for bar in day {
        let price = if high { bar.high } else { bar.low };
        let better = best.is_none_or(|(p, _)| {
            let order = cmp(price, p);
            if high {
                order.is_gt()
            } else {
                order.is_lt()
            }
        });
        if better {
            best = Some((price, bar.bar_end_us));
        }
    }
    best
}

/// The sheet of one symbol as of `at_us`; `None` when no bar ended by then, when the last one that
/// did is too long before, or when the bars do not begin with the day's opening.
pub fn symbol_sheet(inputs: &Inputs<'_>, at_us: u64) -> Option<SymbolSheet> {
    let at = i64::try_from(at_us).ok()?;
    let known = inputs.bars.partition_point(|b| b.bar_end_us <= at);
    let bars = &inputs.bars[..known];
    let last = bars.last()?;
    if at - last.bar_end_us > STALE_US {
        return None;
    }
    let day = bar_day(last.bar_end_us);
    let start = bars.iter().position(|b| bar_day(b.bar_end_us) == day)?;
    let today = &bars[start..];
    if !opened_in_time(&today[0]) {
        return None;
    }
    let before = &bars[..start];
    let yesterday = before
        .last()
        .map(|b| bar_day(b.bar_end_us))
        .map(|d| &before[before.iter().position(|b| bar_day(b.bar_end_us) == d).unwrap_or(0)..]);

    let mut keys: Vec<(String, Fact)> = Vec::new();
    let mut put = |key: &str, fact: Fact| keys.push((key.to_string(), fact));
    put("NOW", price_fact(last.close, None, "当时的现价"));
    if let Some(prev) = before.last() {
        put("PC", price_fact(prev.close, None, "昨收"));
    }
    put("DO", price_fact(today[0].open, Some(today[0].bar_end_us), "今开"));
    if let Some((price, time)) = extreme(today, true) {
        put("DH", price_fact(price, Some(time), "今高"));
    }
    if let Some((price, time)) = extreme(today, false) {
        put("DL", price_fact(price, Some(time), "今低"));
    }
    if let Some(day_before) = yesterday.filter(|d| opened_in_time(&d[0])) {
        if let Some((price, time)) = extreme(day_before, true) {
            put("YH", price_fact(price, Some(time), "昨高"));
        }
        if let Some((price, time)) = extreme(day_before, false) {
            put("YL", price_fact(price, Some(time), "昨低"));
        }
    }
    if let Some(cost) = inputs.cost {
        put("COST", price_fact(cost, None, "持仓成本"));
    }
    if let Some(indicators) = ChartIndicators::of(bars, inputs.vp, inputs.tone) {
        let ticks = |t: i64| Price::new(t, indicators.scale);
        let profiles = &indicators.profiles;
        let usable = |s: &&Segment| s.rows.is_some();
        let forming = profiles.developing.iter().filter(usable);
        let earlier = profiles.segments.iter().rev().filter(usable).take(2);
        for (n, segment) in forming.chain(earlier).enumerate() {
            let (Some(rows), Some(from), Some(to)) = (&segment.rows, bars.get(segment.x1), bars.get(segment.x2)) else {
                continue;
            };
            let (poc, vah, val) = rows.levels_ticks();
            let n = if profiles.developing.as_ref().is_some_and(|d| d.rows.is_some()) {
                n
            } else {
                n + 1
            };
            let Some(word) = SEGMENT_WORDS.get(n) else {
                continue;
            };
            put(
                &format!("S{n}"),
                Fact::Span {
                    from_us: from.bar_end_us,
                    to_us: to.bar_end_us,
                    what: (*word).to_string(),
                },
            );
            for (letter, value, what) in [("P", poc, "POC"), ("H", vah, "价值区上缘"), ("L", val, "价值区下缘")]
            {
                if let Some(price) = ticks(value) {
                    put(&format!("{letter}{n}"), price_fact(price, None, what));
                }
            }
        }
    }
    for (n, price) in inputs.orders.iter().take(LISTED_MAX).enumerate() {
        put(&format!("O{}", n + 1), price_fact(*price, None, "挂单"));
    }
    for (n, (price, name)) in inputs.lines.iter().take(LISTED_MAX).enumerate() {
        let what = if name.trim().is_empty() {
            "图上的线".to_string()
        } else {
            format!("图上的线：{}", name.trim())
        };
        put(&format!("D{}", n + 1), price_fact(*price, None, &what));
    }
    Some(SymbolSheet {
        symbol: inputs.symbol.to_string(),
        name: inputs.name.map(str::to_string),
        day,
        today: (today[0].bar_end_us, last.bar_end_us),
        keys,
    })
}

/// The sheet of the symbols of `items` as of `at_us`; a symbol that cannot have one is left out.
pub fn build(at_us: u64, items: &[Inputs<'_>]) -> Sheet {
    Sheet {
        as_of_us: at_us,
        symbols: items.iter().filter_map(|i| symbol_sheet(i, at_us)).collect(),
    }
}

/// A price as the prompt writes it: two decimals, no separators.
pub fn price_plain(price: Price) -> String {
    cna_price(price).to_string()
}

/// The time of day of `us`, with the date when it is not on `day`.
fn clock(us: i64, day: u32) -> String {
    let Some(t) = local(us) else {
        return String::new();
    };
    if bar_day(us) != day {
        t.format("%m-%d %H:%M").to_string()
    } else {
        t.format("%H:%M").to_string()
    }
}

fn date_clock(us: i64) -> String {
    local(us).map_or_else(String::new, |t| t.format("%m-%d %H:%M").to_string())
}

/// The text of one symbol's sheet for the prompt: a heading with the code and the name, then the
/// keys as `KEY=value（what，time）`, the segments each on a line.
pub fn render_symbol(sheet: &SymbolSheet) -> String {
    let mut text = match &sheet.name {
        Some(name) => format!("{} {name}", sheet.symbol),
        None => sheet.symbol.clone(),
    };
    let mut line = String::new();
    let mut segment: Option<char> = None;
    let flush = |text: &mut String, line: &mut String| {
        if !line.is_empty() {
            text.push_str("\n ");
            text.push_str(line);
            line.clear();
        }
    };
    for (key, fact) in &sheet.keys {
        let group = match key.as_bytes() {
            [b'S' | b'P' | b'H' | b'L', n @ b'0'..=b'9'] => Some(char::from(*n)),
            _ => None,
        };
        if group != segment || (group.is_none() && matches!(key.as_str(), "YH" | "D1")) {
            flush(&mut text, &mut line);
        }
        segment = group;
        if !line.is_empty() {
            line.push(' ');
        }
        match fact {
            Fact::Price { price, time_us, what } => {
                let detail = match (time_us, group) {
                    (Some(us), _) => format!("{what}，{}", clock(*us, sheet.day)),
                    (None, Some(n)) if n != '0' => String::new(),
                    (None, _) => what.clone(),
                };
                if detail.is_empty() {
                    line.push_str(&format!("{key}={}", price_plain(*price)));
                } else {
                    line.push_str(&format!("{key}={}（{detail}）", price_plain(*price)));
                }
            }
            Fact::Span { from_us, to_us, what } => {
                let range = if key == "S0" {
                    format!("{} 到当时", date_clock(*from_us))
                } else {
                    format!("{} 到 {}", date_clock(*from_us), date_clock(*to_us))
                };
                line.push_str(&format!("{key}={what}（{range}）"));
            }
        }
    }
    flush(&mut text, &mut line);
    text
}

/// The text of the sheet for the prompt: one block for each symbol; a sentence saying so when no
/// symbol has a sheet.
pub fn render(sheet: &Sheet) -> String {
    if sheet.symbols.is_empty() {
        return "这则回覆没有提到商品，没有数据可用。".to_string();
    }
    sheet.symbols.iter().map(render_symbol).collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use chrono::NaiveDate;
    use kunlun_client::market_local_to_utc;

    use super::*;

    fn at(day: (i32, u32, u32), h: u32, m: u32) -> i64 {
        let date = NaiveDate::from_ymd_opt(day.0, day.1, day.2).unwrap();
        market_local_to_utc(Market::CnA, date.and_hms_opt(h, m, 0).unwrap()).unwrap()
    }

    fn price(text: &str) -> Price {
        text.parse().unwrap()
    }

    fn bar(end: i64, o: &str, h: &str, l: &str, c: &str) -> BarItem {
        BarItem {
            bar_end_us: end,
            open: price(o),
            high: price(h),
            low: price(l),
            close: price(c),
            volume: 1_000,
            is_final: true,
        }
    }

    /// Bars of a few days: three bars a day, a drift up over the days, the middle bar the day's high
    /// and the third the day's low.
    fn bars(days: &[(i32, u32, u32)]) -> Vec<BarItem> {
        let mut out = Vec::new();
        for (n, day) in days.iter().enumerate() {
            let base = 20.0 + n as f64;
            let p = |x: f64| format!("{x:.2}");
            out.push(bar(
                at(*day, 9, 35),
                &p(base),
                &p(base + 0.2),
                &p(base - 0.1),
                &p(base + 0.1),
            ));
            out.push(bar(
                at(*day, 11, 30),
                &p(base + 0.1),
                &p(base + 0.9),
                &p(base),
                &p(base + 0.5),
            ));
            out.push(bar(
                at(*day, 15, 0),
                &p(base + 0.5),
                &p(base + 0.6),
                &p(base - 0.5),
                &p(base + 0.3),
            ));
        }
        out
    }

    const DAYS: [(i32, u32, u32); 4] = [(2026, 12, 4), (2026, 12, 7), (2026, 12, 8), (2026, 12, 9)];

    fn inputs<'a>(
        bars: &'a [BarItem],
        vp: &'a VpParams,
        tone: &'a ToneParams,
        extra: (&'a [Price], &'a [(Price, String)]),
    ) -> Inputs<'a> {
        Inputs {
            symbol: "600036",
            name: Some("招商银行"),
            bars,
            vp,
            tone,
            cost: Some(price("43.31")),
            orders: extra.0,
            lines: extra.1,
        }
    }

    fn small_vp() -> VpParams {
        VpParams {
            left: 1,
            right: 1,
            rows: 8,
            va_pct: 0.68,
        }
    }

    #[test]
    fn the_keys_are_those_of_the_bars_that_ended_by_the_reply_and_none_of_the_later_ones() {
        let all = bars(&DAYS);
        let (vp, tone) = (small_vp(), ToneParams::default());
        let orders = [price("19.80"), price("19.90")];
        let lines = [(price("21.50"), "旧高".to_string())];
        let i = inputs(&all, &vp, &tone, (&orders, &lines));
        // The reply was written on 12-08 at 11:40: the third day's morning is known, its afternoon
        // and the fourth day are not.
        let sheet = symbol_sheet(&i, at((2026, 12, 8), 11, 40) as u64).unwrap();
        assert_eq!(sheet.day, bar_day(at((2026, 12, 8), 9, 35)));
        assert_eq!(sheet.price("NOW"), Some(price("22.50")), "the close of the 11:30 bar");
        assert_eq!(sheet.price("PC"), Some(price("21.30")), "the close of the day before");
        assert_eq!(sheet.price("DO"), Some(price("22.00")));
        assert_eq!(sheet.time("DO"), Some(at((2026, 12, 8), 9, 35)));
        assert_eq!(
            sheet.price("DH"),
            Some(price("22.90")),
            "the morning's high, not the afternoon's"
        );
        assert_eq!(sheet.time("DH"), Some(at((2026, 12, 8), 11, 30)));
        assert_eq!(sheet.price("DL"), Some(price("21.90")));
        assert_eq!(sheet.price("YH"), Some(price("21.90")));
        assert_eq!(sheet.time("YH"), Some(at((2026, 12, 7), 11, 30)));
        assert_eq!(sheet.price("YL"), Some(price("20.50")));
        assert_eq!(sheet.price("COST"), Some(price("43.31")));
        assert_eq!(
            (sheet.price("O1"), sheet.price("O2")),
            (Some(price("19.80")), Some(price("19.90")))
        );
        assert_eq!(sheet.price("D1"), Some(price("21.50")));
        assert_eq!(sheet.today, (at((2026, 12, 8), 9, 35), at((2026, 12, 8), 11, 30)));
        assert_eq!(sheet.price("DS"), None);
        assert_eq!(sheet.fact("P0").is_some(), sheet.fact("S0").is_some());
    }

    #[test]
    fn a_sheet_made_after_the_close_has_the_whole_day_and_a_later_reply_changes_the_numbers() {
        let all = bars(&DAYS);
        let (vp, tone) = (small_vp(), ToneParams::default());
        let i = inputs(&all, &vp, &tone, (&[], &[]));
        let evening = symbol_sheet(&i, at((2026, 12, 9), 17, 0) as u64).unwrap();
        let morning = symbol_sheet(&i, at((2026, 12, 9), 11, 40) as u64).unwrap();
        assert_eq!(evening.price("DL"), Some(price("22.50")), "the low of the 15:00 bar");
        assert_eq!(morning.price("DL"), Some(price("22.90")));
        assert_eq!(evening.price("NOW"), Some(price("23.30")));
        assert_eq!(evening.price("PC"), Some(price("22.30")));
        assert_eq!(evening.price("O1"), None);
    }

    #[test]
    fn the_segments_have_the_time_of_their_bars_and_numbers_from_the_one_forming() {
        // A zig-zag with a swing every few bars, two days of 48 bars.
        let mut zig = Vec::new();
        for day in [(2026, 12, 8), (2026, 12, 9)] {
            for n in 0..48i64 {
                let end = at(day, 9, 35) + n * 300 * 1_000_000;
                let wave = (n % 12) as f64;
                let mid = 30.0 + if wave < 6.0 { wave } else { 12.0 - wave } * 0.1;
                let p = |x: f64| format!("{x:.2}");
                zig.push(bar(end, &p(mid), &p(mid + 0.05), &p(mid - 0.05), &p(mid)));
            }
        }
        let (vp, tone) = (small_vp(), ToneParams::default());
        let i = inputs(&zig, &vp, &tone, (&[], &[]));
        let sheet = symbol_sheet(&i, at((2026, 12, 9), 15, 0) as u64).unwrap();
        let (from, to) = sheet.span("S0").expect("a segment forming");
        assert!(from < to && to == zig.last().unwrap().bar_end_us);
        assert!(sheet.price("P0").is_some() && sheet.price("H0").is_some() && sheet.price("L0").is_some());
        let (_, previous_end) = sheet.span("S1").expect("a segment before it");
        assert_eq!(
            previous_end, from,
            "the segment before ends where the forming one starts"
        );
        assert!(sheet.price("P0").unwrap().mantissa != 0);
        let text = render_symbol(&sheet);
        assert!(
            text.contains("S0=正在形成的一段（") && text.contains("到当时）"),
            "{text}"
        );
        assert!(text.contains("S1=上一段（"), "{text}");
    }

    #[test]
    fn there_is_no_sheet_without_bars_before_the_reply_or_when_the_bars_do_not_reach_back() {
        let all = bars(&DAYS);
        let (vp, tone) = (small_vp(), ToneParams::default());
        let i = inputs(&all, &vp, &tone, (&[], &[]));
        assert!(
            symbol_sheet(&i, at((2026, 12, 3), 12, 0) as u64).is_none(),
            "before the first bar"
        );
        assert!(
            symbol_sheet(&i, at((2026, 12, 25), 12, 0) as u64).is_none(),
            "long after the last"
        );
        let none = inputs(&[], &vp, &tone, (&[], &[]));
        assert!(symbol_sheet(&none, at((2026, 12, 8), 12, 0) as u64).is_none());
        // Bars that begin in the afternoon of the day do not hold the day's open and high.
        let late: Vec<BarItem> = all
            .iter()
            .filter(|b| b.bar_end_us >= at((2026, 12, 9), 15, 0))
            .cloned()
            .collect();
        let late = inputs(&late, &vp, &tone, (&[], &[]));
        assert!(symbol_sheet(&late, at((2026, 12, 9), 16, 0) as u64).is_none());
        // Over a weekend the last day's bars still say what the market was.
        assert!(symbol_sheet(&i, at((2026, 12, 12), 10, 0) as u64).is_some());
        // The first day of the bars has no day before it: no close, high or low of yesterday.
        let first = symbol_sheet(&i, at((2026, 12, 4), 16, 0) as u64).unwrap();
        assert!(first.price("PC").is_none() && first.price("YH").is_none() && first.price("DH").is_some());
    }

    #[test]
    fn the_text_of_a_sheet_has_a_block_for_each_symbol_with_prices_without_separators() {
        let all = bars(&DAYS);
        let (vp, tone) = (small_vp(), ToneParams::default());
        let orders = [price("19.80")];
        let lines = [(price("21.50"), "旧高".to_string()), (price("21.60"), String::new())];
        let i = inputs(&all, &vp, &tone, (&orders, &lines));
        let sheet = build(at((2026, 12, 9), 17, 0) as u64, &[i]);
        let text = render(&sheet);
        assert!(
            text.starts_with("600036 招商银行\n NOW=23.30（当时的现价） PC=22.30（昨收） DO=23.00（今开，09:35）"),
            "{text}"
        );
        assert!(
            text.contains("DH=23.90（今高，11:30）") && text.contains("DL=22.50（今低，15:00）"),
            "{text}"
        );
        assert!(
            text.contains("YH=22.90（昨高，12-08 11:30）") && text.contains("YL=21.50（昨低，12-08 15:00）"),
            "{text}"
        );
        assert!(
            text.contains("COST=43.31（持仓成本）") && text.contains("O1=19.80（挂单）"),
            "{text}"
        );
        assert!(
            text.contains("D1=21.50（图上的线：旧高）") && text.contains("D2=21.60（图上的线）"),
            "{text}"
        );
        assert!(!text.contains(','), "no thousands separator: {text}");
        assert_eq!(render(&Sheet::default()), "这则回覆没有提到商品，没有数据可用。");
        let big = [bar(
            at((2026, 12, 9), 9, 35),
            "1523.10",
            "1600.00",
            "1500.00",
            "1523.10",
        )];
        let big = Inputs {
            bars: &big,
            ..inputs(&all, &vp, &tone, (&[], &[]))
        };
        let sheet = symbol_sheet(&big, at((2026, 12, 9), 10, 0) as u64).unwrap();
        assert!(render_symbol(&sheet).contains("NOW=1523.10"));
    }
}
