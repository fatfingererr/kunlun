//! The text of a script, read into lines.
//!
//! A script is one action to a line, played from the top down. The first word of a line says which:
//! `看 <code>` turns the chart to a symbol, `说 <sentence>` is a sentence for the bubble (a `{KEY}` in
//! it stands for a price of the sheet), `画 线|框|箭头 <where> ｜name｜role` draws on the chart, and
//! `情 <mood>` says how she looks for the next sentence.
//!
//! The reading is forgiving, because a model wrote the text: the word must be followed by a space, a
//! wide space, `:` or `：` (so that a line that starts with `说明：` is not a sentence), both `｜` and
//! `|` divide the parts of a drawing, keys are not case sensitive and `今天` is `today`. A line that
//! is not an action is skipped and counted, one bad line does not spoil the others, and the lines of
//! a code fence are looked at like any other. Whether a key exists or a price is believable is for
//! [`super::check`]. Pure.

use kunlun_client::Price;

use super::{Mood, Role};

/// A price a drawing is put at: a key of the sheet, or a price the reply quotes.
#[derive(Debug, Clone, PartialEq)]
pub enum Spot {
    /// A key of the sheet, in capitals
    Key(String),
    /// A price written out
    Price(Price),
}

/// The time a box covers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Span {
    /// A segment of the volume profile by its key (`S0`, `S1`, …), in capitals
    Key(String),
    /// The trading day of the sheet
    Today,
}

/// What a `画` line asks for.
#[derive(Debug, Clone, PartialEq)]
pub enum DrawLine {
    /// A horizontal line
    Level {
        /// Its price
        at: Spot,
        /// Its name; may be empty
        name: String,
        /// What it means
        role: Role,
    },
    /// A box between two prices over a stretch of time
    Zone {
        /// One price
        a: Spot,
        /// The other price
        b: Spot,
        /// The time it covers
        span: Span,
        /// Its name; may be empty
        name: String,
        /// What it means
        role: Role,
    },
    /// An arrow at a key that has a time
    Arrow {
        /// The key, in capitals
        at: String,
        /// Its name; may be empty
        name: String,
        /// What it means
        role: Role,
    },
}

/// One line of a script.
#[derive(Debug, Clone, PartialEq)]
pub enum Line {
    /// Turn the chart to this symbol (as written)
    Look(String),
    /// A sentence
    Say(String),
    /// A drawing
    Draw(DrawLine),
    /// A mood for the next sentence
    Mood(Mood),
}

/// A script read.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Parsed {
    /// The lines that were understood, in order
    pub lines: Vec<Line>,
    /// How many lines were not understood
    pub skipped: u32,
}

/// The text after `word` at the start of `line` when a space, a wide space, `:` or `：` follows it.
fn after(line: &str, word: char) -> Option<&str> {
    let rest = line.strip_prefix(word)?;
    let mut chars = rest.chars();
    match chars.next() {
        Some(' ' | '\t' | '\u{3000}' | ':' | '：') => Some(chars.as_str().trim()),
        _ => None,
    }
}

/// A price or a key as the script writes it: braces are allowed around a key.
fn spot(token: &str) -> Option<Spot> {
    let token = token.trim().trim_start_matches('{').trim_end_matches('}');
    let first = token.chars().next()?;
    if first.is_ascii_digit() {
        let price: Price = token.parse().ok()?;
        return Some(Spot::Price(price));
    }
    key(token).map(Spot::Key)
}

/// A key in capitals: letters, then digits.
fn key(token: &str) -> Option<String> {
    let token = token.trim().trim_start_matches('{').trim_end_matches('}');
    let letters = token.chars().take_while(char::is_ascii_alphabetic).count();
    let digits = token.chars().skip(letters).take_while(char::is_ascii_digit).count();
    if letters == 0 || letters + digits != token.chars().count() {
        return None;
    }
    Some(token.to_ascii_uppercase())
}

fn span(token: &str) -> Span {
    let token = token.trim();
    if token == "今天" || token.eq_ignore_ascii_case("today") {
        return Span::Today;
    }
    key(token).map_or(Span::Today, Span::Key)
}

fn draw(rest: &str) -> Option<DrawLine> {
    let mut parts = rest.split(['｜', '|']);
    let head = parts.next()?;
    let name = parts.next().map(|n| n.trim().to_string()).unwrap_or_default();
    let role = parts.next().and_then(Role::from_word).unwrap_or(Role::Neutral);
    let mut words = head.split_whitespace();
    let kind = words.next()?;
    let args: Vec<&str> = words.collect();
    match kind {
        "线" => Some(DrawLine::Level {
            at: spot(args.first()?)?,
            name,
            role,
        }),
        "框" => {
            if args.len() < 2 {
                return None;
            }
            Some(DrawLine::Zone {
                a: spot(args[0])?,
                b: spot(args[1])?,
                span: args.get(2).map_or(Span::Today, |t| span(t)),
                name,
                role,
            })
        }
        "箭头" => Some(DrawLine::Arrow {
            at: key(args.first()?)?,
            name,
            role,
        }),
        _ => None,
    }
}

fn read(line: &str) -> Option<Line> {
    if let Some(rest) = after(line, '看') {
        let code = rest.split_whitespace().next()?;
        return Some(Line::Look(code.to_string()));
    }
    if let Some(rest) = after(line, '说') {
        return (!rest.is_empty()).then(|| Line::Say(rest.to_string()));
    }
    if let Some(rest) = after(line, '画') {
        return draw(rest).map(Line::Draw);
    }
    if let Some(rest) = after(line, '情') {
        return Mood::from_word(rest.split_whitespace().next()?).map(Line::Mood);
    }
    None
}

/// Reads the whole text of a script.
pub fn parse(text: &str) -> Parsed {
    let mut parsed = Parsed::default();
    for raw in text.lines() {
        let line = raw.trim().trim_start_matches('\u{feff}');
        if line.is_empty() || line.starts_with("```") {
            continue;
        }
        match read(line) {
            Some(read) => parsed.lines.push(read),
            None => parsed.skipped += 1,
        }
    }
    parsed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn price(text: &str) -> Spot {
        Spot::Price(text.parse().unwrap())
    }

    #[test]
    fn every_kind_of_line_is_read() {
        let text = "看 600036\n情 担心\n说 今天的控制点在 {P0}。\n画 线 P0 ｜今日控制点｜中性\n\
                    画 框 L0 H0 S0 ｜今日价值区｜压力\n画 箭头 DL ｜踩稳回升｜支撑\n";
        let parsed = parse(text);
        assert_eq!(parsed.skipped, 0);
        assert_eq!(
            parsed.lines,
            [
                Line::Look("600036".into()),
                Line::Mood(Mood::Worried),
                Line::Say("今天的控制点在 {P0}。".into()),
                Line::Draw(DrawLine::Level {
                    at: Spot::Key("P0".into()),
                    name: "今日控制点".into(),
                    role: Role::Neutral
                }),
                Line::Draw(DrawLine::Zone {
                    a: Spot::Key("L0".into()),
                    b: Spot::Key("H0".into()),
                    span: Span::Key("S0".into()),
                    name: "今日价值区".into(),
                    role: Role::Resist
                }),
                Line::Draw(DrawLine::Arrow {
                    at: "DL".into(),
                    name: "踩稳回升".into(),
                    role: Role::Support
                }),
            ]
        );
    }

    #[test]
    fn the_word_must_stand_alone_before_the_rest_of_the_line() {
        let parsed = parse("说明：这不是台词\n说：这是\n说\u{3000}全形空白\n说这样不行\n看:600519\n画线 P0\n");
        assert_eq!(
            parsed.lines,
            [
                Line::Say("这是".into()),
                Line::Say("全形空白".into()),
                Line::Look("600519".into())
            ]
        );
        assert_eq!(parsed.skipped, 3);
    }

    #[test]
    fn either_bar_divides_the_parts_keys_have_any_case_and_a_price_may_be_written_out() {
        let parsed = parse("画 线 p0 |今日POC|中性\n画 线 34.20 ｜昨高｜压力\n画 线 {P1} ｜旧｜支撑\n画 框 24.5 {h0} 今天 ｜带｜压力\n画 框 L0 H0 Today ｜带\n");
        assert_eq!(parsed.skipped, 0);
        let level = |at: Spot, name: &str, role| {
            Line::Draw(DrawLine::Level {
                at,
                name: name.into(),
                role,
            })
        };
        assert_eq!(parsed.lines[0], level(Spot::Key("P0".into()), "今日POC", Role::Neutral));
        assert_eq!(parsed.lines[1], level(price("34.20"), "昨高", Role::Resist));
        assert_eq!(parsed.lines[2], level(Spot::Key("P1".into()), "旧", Role::Support));
        assert_eq!(
            parsed.lines[3],
            Line::Draw(DrawLine::Zone {
                a: price("24.5"),
                b: Spot::Key("H0".into()),
                span: Span::Today,
                name: "带".into(),
                role: Role::Resist
            })
        );
        assert!(
            matches!(
                &parsed.lines[4],
                Line::Draw(DrawLine::Zone {
                    span: Span::Today,
                    role: Role::Neutral,
                    ..
                })
            ),
            "a missing role is neutral"
        );
    }

    #[test]
    fn what_is_not_an_action_is_skipped_and_counted_and_the_rest_is_kept() {
        let text = "好的，下面是台本：\n```\n看 600036\n说 第一句\n情 生气\n画 圆 P0\n画 线 ｜没有位置｜中性\n画 框 P0\n画 箭头 34.2\n\n  说 第二句  \n```\n";
        let parsed = parse(text);
        assert_eq!(
            parsed.lines,
            [
                Line::Look("600036".into()),
                Line::Say("第一句".into()),
                Line::Say("第二句".into())
            ]
        );
        assert_eq!(parsed.skipped, 6, "the opening, an unknown mood, and four bad drawings");
    }

    #[test]
    fn a_text_without_an_action_reads_as_nothing_and_a_look_needs_a_code() {
        assert_eq!(parse(""), Parsed::default());
        let parsed = parse("看 \n看\n说 \n");
        assert!(parsed.lines.is_empty());
        assert_eq!(parsed.skipped, 3);
        let parsed = parse("\u{feff}说 开头有标记");
        assert_eq!(parsed.lines, [Line::Say("开头有标记".into())]);
    }
}
