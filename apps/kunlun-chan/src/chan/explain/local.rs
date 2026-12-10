//! Steps made from the reply's own text, for when no script is to be had.
//!
//! The reply is Markdown; it is read as plain text, cut into sentences at 。！？； and at line breaks
//! (a list without its marks, a table row as one line), and each sentence becomes a step. The chart
//! turns to a symbol where the text first names it, and the prices the sentences quote are drawn by
//! [`annotate`](super::annotate). The tags she writes for the program (`[建议 买 600519]`) are not
//! said. Nothing is added to the reply: the sentences are hers. Pure.

use kunlun_client::Price;

use super::annotate::{annotate, Facts};
use super::mention::Vocabulary;
use super::sheet::Sheet;
use super::{split_long, Step, STEPS_MAX};

/// The tags she writes for the program.
const TAGS: [&str; 3] = ["建议", "建議", "警告"];

/// What the steps are made from.
#[derive(Debug, Clone, Copy)]
pub struct Input<'a> {
    /// The reply, Markdown
    pub reply: &'a str,
    /// The player's line it answers; empty when she spoke first
    pub player: &'a str,
    /// The names to find symbols by
    pub vocabulary: &'a Vocabulary,
    /// The sheets, which may be empty
    pub sheet: &'a Sheet,
    /// The last price of symbols without a sheet
    pub last_prices: &'a [(String, Price)],
}

/// `line` without the tags she writes for the program and with a link as its words.
fn without_brackets(line: &str) -> String {
    let mut out = String::new();
    let mut rest = line;
    while let Some(open) = rest.find('[') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let Some(close) = after.find(']') else {
            out.push_str(&rest[open..]);
            return out;
        };
        let inner = &after[..close];
        let tail = &after[close + 1..];
        if TAGS.iter().any(|t| inner.trim_start().starts_with(t)) {
            rest = tail;
        } else if let Some(link) = tail
            .strip_prefix('(')
            .and_then(|t| t.find(')').map(|end| &t[end + 1..]))
        {
            out.push_str(inner);
            rest = link;
        } else {
            out.push('[');
            out.push_str(inner);
            out.push(']');
            rest = tail;
        }
    }
    out.push_str(rest);
    out
}

/// The text of a line of Markdown without its marks; `None` for a line that holds no words (a rule,
/// a fence, the line under a table's head).
fn plain_line(line: &str) -> Option<String> {
    let line = line.trim();
    if line.starts_with("```") || line.starts_with("~~~") {
        return None;
    }
    if !line.is_empty()
        && line
            .chars()
            .all(|c| matches!(c, '|' | '-' | ':' | ' ' | '=' | '_' | '*'))
    {
        return None;
    }
    let mut text = line.trim_start_matches('#').trim_start().to_string();
    if let Some(rest) = text.strip_prefix('>') {
        text = rest.trim_start().to_string();
    }
    for mark in ["- ", "* ", "+ "] {
        if let Some(rest) = text.strip_prefix(mark) {
            text = rest.trim_start().to_string();
            break;
        }
    }
    let digits = text.chars().take_while(char::is_ascii_digit).count();
    if digits > 0 && digits <= 2 {
        let tail = &text[digits..];
        if let Some(rest) = tail.strip_prefix(['.', ')', '、']) {
            if rest.starts_with(' ') {
                text = rest.trim_start().to_string();
            }
        }
    }
    if text.starts_with('|') {
        text = text
            .split('|')
            .map(str::trim)
            .filter(|cell| !cell.is_empty())
            .collect::<Vec<_>>()
            .join("，");
    }
    let text = without_brackets(&text);
    let text: String = text
        .replace("**", "")
        .replace("__", "")
        .replace("~~", "")
        .chars()
        .filter(|c| !matches!(c, '`' | '*'))
        .collect();
    let text = text.trim().to_string();
    (!text.is_empty()).then_some(text)
}

/// The reply as plain text, a line for each paragraph, item or table row.
pub fn plain_text(markdown: &str) -> String {
    markdown.lines().filter_map(plain_line).collect::<Vec<_>>().join("\n")
}

/// The sentences of a plain text: cut at 。！？； (the ！ and ？ stay, the others go) and at line
/// breaks, pieces without two characters of words left out, and a sentence longer than the bubble
/// holds cut at a comma.
pub fn sentences(plain: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in plain.lines() {
        let mut current = String::new();
        let mut flush = |current: &mut String| {
            let sentence = current.trim().to_string();
            current.clear();
            if sentence.chars().filter(|c| c.is_alphanumeric()).count() >= 2 {
                out.extend(split_long(&sentence));
            }
        };
        for c in line.chars() {
            match c {
                '。' | '；' => flush(&mut current),
                '！' | '？' => {
                    current.push(c);
                    flush(&mut current);
                }
                _ => current.push(c),
            }
        }
        flush(&mut current);
    }
    out
}

/// The steps of the reply: one for each sentence, with the symbol it is about and the drawings of
/// the prices it quotes; at most [`STEPS_MAX`].
pub fn steps(input: &Input<'_>) -> Vec<Step> {
    let focus = input.vocabulary.mentioned(&[input.reply, input.player]);
    let mut current: Option<String> = None;
    let mut steps = Vec::new();
    for sentence in sentences(&plain_text(input.reply)) {
        let first = input
            .vocabulary
            .hits(&sentence)
            .into_iter()
            .find(|h| focus.contains(&h.symbol));
        if let Some(hit) = first {
            current = Some(hit.symbol);
        }
        steps.push(Step {
            symbol: current.clone(),
            ..Step::plain(&sentence)
        });
        if steps.len() >= STEPS_MAX {
            break;
        }
    }
    annotate(
        steps,
        &Facts {
            sheet: input.sheet,
            reply: input.reply,
            player: input.player,
            last_prices: input.last_prices,
        },
    )
    .0
}

#[cfg(test)]
mod tests {
    use super::super::mention::Named;
    use super::super::sheet::{Fact, SymbolSheet};
    use super::super::Role;
    use super::*;

    fn price(text: &str) -> Price {
        text.parse().unwrap()
    }

    fn vocabulary() -> Vocabulary {
        let names = vec![Named::new("600036", "招商银行"), Named::new("600887", "伊利股份")];
        Vocabulary {
            book: names.clone(),
            attention: names,
        }
    }

    fn sheet() -> Sheet {
        let fact = |p: &str| Fact::Price {
            price: price(p),
            time_us: None,
            what: String::new(),
        };
        Sheet {
            as_of_us: 1,
            symbols: vec![SymbolSheet {
                symbol: "600036".into(),
                name: None,
                day: 20261209,
                today: (1, 2),
                keys: vec![
                    ("NOW".into(), fact("44.09")),
                    ("YH".into(), fact("44.23")),
                    ("P0".into(), fact("44.07")),
                    ("L0".into(), fact("43.80")),
                    ("D1".into(), fact("43.50")),
                ],
            }],
        }
    }

    #[test]
    fn markdown_is_read_as_plain_sentences_without_marks_or_the_tags_for_the_program() {
        let reply = "## 看法\n**招商银行**很强。[建议 买 600036]\n- 控制点 44.07，在上方！\n1. 放量才算数；缩量不算\n> 引用的话\n\n| 价 | 说明 |\n|---|---|\n| 44.07 | 控制点 |\n```\n代码里的话\n```\n详见[这里](http://x)，好吗？[警告 600036]";
        let sentences = sentences(&plain_text(reply));
        assert_eq!(
            sentences,
            [
                "看法",
                "招商银行很强",
                "控制点 44.07，在上方！",
                "放量才算数",
                "缩量不算",
                "引用的话",
                "价，说明",
                "44.07，控制点",
                "代码里的话",
                "详见这里，好吗？"
            ]
        );
    }

    #[test]
    fn short_scraps_are_left_out_and_a_long_sentence_is_cut_at_a_comma() {
        let long = format!("{}，{}。", "甲".repeat(30), "乙".repeat(30));
        let got = sentences(&plain_text(&format!("好。\n！\n{long}")));
        assert_eq!(got.len(), 2);
        assert!(got.iter().all(|s| s.chars().count() <= 40));
        assert!(sentences("").is_empty());
    }

    #[test]
    fn the_chart_turns_where_a_symbol_is_first_named_and_a_sheet_price_gets_a_line_named_after_its_key() {
        let (vocabulary, sheet) = (vocabulary(), sheet());
        let reply =
            "先说结论。招商银行今天很强。控制点在 44.07，下沿 43.80。现价 44.09 不画。伊利股份相反。它在 64.50 附近。";
        let input = Input {
            reply,
            player: "",
            vocabulary: &vocabulary,
            sheet: &sheet,
            last_prices: &[("600887".into(), price("64.60"))],
        };
        let steps = steps(&input);
        let symbols: Vec<_> = steps.iter().map(|s| s.symbol.as_deref()).collect();
        assert_eq!(
            symbols,
            [
                None,
                Some("600036"),
                Some("600036"),
                Some("600036"),
                Some("600887"),
                Some("600887")
            ]
        );
        let names: Vec<Vec<&str>> = steps
            .iter()
            .map(|s| s.draws.iter().map(|d| d.name.as_str()).collect())
            .collect();
        assert_eq!(names[2], ["今日POC", "今日价值区下缘"]);
        assert!(names[3].is_empty(), "the price of the day is not drawn");
        assert_eq!(names[5], ["关键价位"], "no sheet: near the last price");
        assert!(steps[5].draws[0].role == Role::Neutral);
        assert_eq!(steps[2].draws[1].role, Role::Support, "a low is a support");
    }

    #[test]
    fn a_symbol_without_a_sheet_gets_one_line_for_each_price_near_its_last_price() {
        let (vocabulary, sheet) = (vocabulary(), sheet());
        let reply = "伊利股份 64.50 和 64.55。64.50 又说一次，64.60 也有，64.65 和 64.70 也有。";
        let input = Input {
            reply,
            player: "",
            vocabulary: &vocabulary,
            sheet: &sheet,
            last_prices: &[("600887".into(), price("64.60"))],
        };
        let steps = steps(&input);
        let lines: Vec<usize> = steps.iter().map(|s| s.draws.len()).collect();
        assert_eq!(lines, [2, 3], "64.50 is on the chart when it is said again");
        assert_eq!(steps[1].again.len(), 1);
        let far = Input {
            last_prices: &[("600887".into(), price("10.00"))],
            ..input
        };
        assert!(
            steps_of(&far).iter().all(|s| s.draws.is_empty()),
            "nothing near the last price"
        );
        let unknown = Input {
            last_prices: &[],
            ..input
        };
        assert!(
            steps_of(&unknown).iter().all(|s| s.draws.is_empty()),
            "no last price known"
        );
    }

    fn steps_of(input: &Input<'_>) -> Vec<Step> {
        steps(input)
    }

    #[test]
    fn at_most_forty_steps_and_the_player_line_can_name_the_symbol() {
        let (vocabulary, sheet) = (vocabulary(), sheet());
        let reply: String = (0..60).map(|n| format!("第{n}句话。")).collect();
        let input = Input {
            reply: &reply,
            player: "招商银行怎么看",
            vocabulary: &vocabulary,
            sheet: &sheet,
            last_prices: &[],
        };
        assert_eq!(steps(&input).len(), STEPS_MAX);
    }

    #[test]
    fn the_reply_of_a_model_session_becomes_steps_that_follow_its_three_symbols() {
        let reply = include_str!("../../../tests/fixtures/explain/three_stocks.reply.txt");
        let mut vocabulary = vocabulary();
        vocabulary.book.push(Named::new("000651", "格力电器"));
        let sheet = Sheet::default();
        let input = Input {
            reply,
            player: "你怎么看今天的 market profile",
            vocabulary: &vocabulary,
            sheet: &sheet,
            last_prices: &[],
        };
        let steps = steps(&input);
        assert!(steps.len() > 10 && steps.len() <= STEPS_MAX);
        let mut path: Vec<Option<&str>> = steps.iter().map(|s| s.symbol.as_deref()).collect();
        path.dedup();
        // The closing sentence names the three again and starts with the first of them.
        assert_eq!(
            path,
            [None, Some("600036"), Some("600887"), Some("000651"), Some("600036")]
        );
        assert!(steps
            .iter()
            .all(|s| s.draws.is_empty() && !s.say.contains("**") && !s.say.starts_with('-')));
        assert!(steps.iter().any(|s| s.say.starts_with("今 developing POC 44.07")));
    }
}
