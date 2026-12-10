//! The prompt that asks her to write the script of an explanation.
//!
//! One text holds everything the model needs, because the conversation it is sent in has no
//! memory and no persona of its own: who she is, what the player asked, her reply, the sheet of
//! prices as they were when she wrote the reply, the prices now, the words the player already
//! knows, what she keeps of the player, how to explain, the format of a script and an example. The
//! rules of the sections are fixed text; what changes is filled in. Five of the rules of how to
//! explain are a matter of style and are read from the persona file `EXPLAIN.md` (the shipped one,
//! with the sections of the account's own laid over it); the rest, which keep her to what the reply
//! and the sheet say, and the format of a script, are not the player's to change. A reply that names no
//! symbol (a concept, not a chart) is explained under two other rules, which keep her to the reply's
//! own formula and example. Pure.

use kunlun_client::{utc_to_market_local, Market, Price};
use kunlun_trading_app::model::chart_objects::price_value;

use super::annotate::quoted_prices;
use super::sheet::{price_plain, render, Sheet};
use crate::brain::persona::{split_sections, EXPLAIN_FILE};
use crate::i18n::named;

/// The fewest sentences asked for.
pub const SENTENCES_MIN: usize = 4;
/// The most sentences asked for.
pub const SENTENCES_MAX: usize = 16;
/// How many characters of the reply make one sentence.
const CHARS_PER_SENTENCE: f64 = 45.0;
/// A line of the player's longer than this adds a third of its length to the reply's.
const LONG_LINE_CHARS: usize = 100;
/// How far a price may have moved since the reply, as a share, to be called the same.
const MOVED: f64 = 0.005;
/// What the player's line is when she spoke first.
const SPOKE_FIRST: &str = "（你主动说的）";

/// How long the explanation is to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Length {
    /// Shorter than usual
    Short,
    /// As long as the reply asks for
    #[default]
    Normal,
    /// More detail
    Long,
}

impl Length {
    fn factor(self) -> f64 {
        match self {
            Length::Short => 0.6,
            Length::Normal => 1.0,
            Length::Long => 1.5,
        }
    }
}

/// The headings of the style rules in `EXPLAIN.md`, in the order of the rules: points 1, 3, 4, 5
/// and 6 of 【怎么讲】.
const STYLE_HEADINGS: [&str; 5] = ["## 看图", "## 说话", "## 行话", "## 画图", "## 换商品"];
/// The most characters of a rule that is read from a file.
const RULE_CHARS_MAX: usize = 400;

/// The style rules of an explanation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Style {
    rules: [String; 5],
}

/// The text of the section headed `heading` of `file`, as one line; empty when there is none.
fn rule_of(file: &str, heading: &str) -> String {
    split_sections(file)
        .into_iter()
        .find(|s| s.heading.as_deref() == Some(heading))
        .map(|s| {
            let line: Vec<&str> = s.body.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
            line.join(" ").chars().take(RULE_CHARS_MAX).collect()
        })
        .unwrap_or_default()
}

impl Style {
    /// The shipped rules, each replaced by the section of the same name in `account` (the text of
    /// the account's `EXPLAIN.md`) when that has words in it; a missing section, an empty one and a
    /// heading the shipped file does not have change nothing.
    pub fn with(account: &str) -> Style {
        let rules = STYLE_HEADINGS.map(|heading| {
            let own = rule_of(account, heading);
            if own.is_empty() {
                rule_of(EXPLAIN_FILE.1, heading)
            } else {
                own
            }
        });
        Style { rules }
    }
}

/// What the prompt is made from.
#[derive(Debug, Clone, Copy)]
pub struct Input<'a> {
    /// The reply, Markdown
    pub reply: &'a str,
    /// When the reply was written, in microseconds
    pub reply_us: u64,
    /// The player's line it answers; empty when she spoke first
    pub player: &'a str,
    /// The sheets of the symbols the reply names, as of the reply
    pub sheet: &'a Sheet,
    /// How many symbols the reply and the player's line name; none makes the explanation of a concept
    pub named: usize,
    /// The symbol the chart shows now, with its name, for a concept's sheet to say to leave alone
    pub chart: Option<&'a str>,
    /// The time now, in microseconds
    pub now_us: u64,
    /// The last price of the symbols that have bars, now
    pub last_prices: &'a [(String, Price)],
    /// The words the player knows, as [`super::words::known`] lists them
    pub known: &'a [&'a str],
    /// What she keeps of the player (`USER.md`); blank when nothing
    pub user_md: &'a str,
    /// How long the explanation is to be
    pub length: Length,
    /// The rules of how to explain that are a matter of style
    pub style: &'a Style,
}

/// `reply` without the tags she writes for the program (`[建议 买 600519]`, `[警告 600519]`); the
/// model must not read advice into the script that the player never saw as words.
pub fn strip_tags(reply: &str) -> String {
    let mut lines: Vec<String> = Vec::new();
    for line in reply.lines() {
        let mut out = String::new();
        let mut rest = line;
        let mut cut = false;
        while let Some(open) = rest.find('[') {
            out.push_str(&rest[..open]);
            let after = &rest[open + 1..];
            match after.find(']') {
                Some(close) if is_tag(&after[..close]) => {
                    cut = true;
                    rest = &after[close + 1..];
                }
                _ => {
                    out.push('[');
                    rest = after;
                }
            }
        }
        out.push_str(rest);
        // A line that held nothing but a tag leaves no blank line behind.
        if !(cut && out.trim().is_empty()) {
            lines.push(if cut { out.trim_start().to_string() } else { out });
        }
    }
    lines.join("\n").trim().to_string()
}

fn is_tag(inner: &str) -> bool {
    let inner = inner.trim_start();
    ["建议", "建議", "警告"].iter().any(|t| inner.starts_with(t))
}

/// How many sentences the script is asked to have: one for every 45 characters of the reply, tags
/// and the blanks at its ends left out (a long line of the player's adds a third of its length), and
/// no fewer than one for each price the reply quotes and one more; scaled by `length`, between 4 and
/// 16.
pub fn sentence_count(reply: &str, player: &str, length: Length) -> usize {
    count_of(reply, player, length, quoted_prices(reply))
}

/// The number of sentences for a reply in which `prices` prices are to be told.
fn count_of(reply: &str, player: &str, length: Length, prices: usize) -> usize {
    let mut chars = strip_tags(reply).chars().count();
    let player_chars = player.trim().chars().count();
    if player_chars > LONG_LINE_CHARS {
        chars += player_chars / 3;
    }
    let wanted = (chars as f64 / CHARS_PER_SENTENCE).max(if prices > 0 { prices as f64 + 1.0 } else { 0.0 });
    let sentences = (wanted * length.factor()).round();
    (sentences as usize).clamp(SENTENCES_MIN, SENTENCES_MAX)
}

/// `us` as the market's date and time, `2026-12-09 14:38`.
fn stamp(us: u64) -> String {
    i64::try_from(us)
        .ok()
        .and_then(|us| utc_to_market_local(Market::CnA, us))
        .map_or_else(String::new, |t| t.format("%Y-%m-%d %H:%M").to_string())
}

/// What the prompt says about the prices now: the time, and for each symbol of the sheet that has a
/// price now how far it has moved from the reply's price; "about the same" when none has moved
/// by more than half a percent.
fn now_line(input: &Input<'_>) -> String {
    let time = stamp(input.now_us);
    let mut moves = Vec::new();
    for symbol in &input.sheet.symbols {
        let (Some(then), Some((_, now))) = (
            symbol.now(),
            input.last_prices.iter().find(|(s, _)| *s == symbol.symbol),
        ) else {
            continue;
        };
        let then_value = price_value(then);
        if then_value <= 0.0 {
            continue;
        }
        let share = price_value(*now) / then_value - 1.0;
        let name = symbol.name.as_deref().unwrap_or(&symbol.symbol);
        moves.push((name.to_string(), *now, share));
    }
    if moves.is_empty() {
        return time;
    }
    if moves.iter().all(|(_, _, share)| share.abs() < MOVED) {
        return format!("{time}，各档价格跟当时差不多");
    }
    let parts: Vec<String> = moves
        .iter()
        .map(|(name, now, share)| {
            let how = if share.abs() < MOVED {
                "跟当时差不多".to_string()
            } else {
                let way = if *share > 0.0 { "高" } else { "低" };
                format!("比当时{way} {:.1}%", share.abs() * 100.0)
            };
            format!("{name} 现价 {}（{how}）", price_plain(*now))
        })
        .collect();
    format!("{time}；{}", parts.join("；"))
}

/// What stands under 【资料】.
fn data_text(input: &Input<'_>) -> String {
    if input.named > 0 {
        return render(input.sheet);
    }
    match input.chart {
        Some(chart) => format!("（这则回覆没有提到商品。图表现在是 {chart}，跟这则回覆无关就不要用。）"),
        None => "（这则回覆没有提到商品。）".to_string(),
    }
}

/// The first rule of 【怎么讲】 for a reply that is a concept.
const RULE_LOOK_CONCEPT: &str =
    "这则回覆是在讲一个观念，没有图要看。用更白的话把它讲清楚，回覆里的公式和例子一定要留着，不要换成别的例子。";

/// The rules of 【怎么讲】 that stay the same for every reply and are not the player's to change: the
/// last three, which hold her to what the reply and the sheet say, to the keys of prices and to plain
/// words.
const RULES_FIXED: [&str; 3] = [
    "只讲两种东西：回覆里说过的，和【资料】里看得到的。理由、比喻、操作方法，回覆没说就不要自己补，宁可少讲一句。跟买卖有关的话（追、接、挂、加仓、减仓、停手…）一定要在回覆里找得到，条件（放量、站稳、跌破、不给回跌…）方向不能变。讲的是你当时的看法，不要拿现在的行情去改它；现在跟当时差很多时，最多在最后一句提醒一下。",
    "价格一律写成键，例如 {P0}，程序会换成数字。只有回覆里出现过、资料里没有键的价格，才直接写数字。不要自己算价格。时间也只说资料里写的，不要说「今早」「今晚」。",
    "不要写 Markdown、表情符号、动作说明，也不要说「接下来我要画」「话题转到」这种幕后的话。",
];

/// Who she is and what this is for, from the first line of the prompt to the end of 【场景】.
const WHO: &str =
    "你是昆仑酱，二十岁的新人交易员，玩家的交易搭档。用成交量分布（POC、价值区）看盘。一律用简体中文，可爱但数字精准。";
const SCENE: &str = "【场景】讲解。玩家按了你某一则回覆旁边的「讲解」。你现在站在图表旁边，用头上的泡泡一句一句讲给玩家听：玩家的眼睛看着图表，泡泡一次只出现一句，讲到关键的地方，你说的那个价位就会在图上画出来。程序照你写的台本演出。";

/// The format of a script and an example of one; the prompt ends with them.
const FORMAT: &str = "【台本格式】
一行一个动作，从上到下演出；前后不要写别的话，不要用代码框，不要用工具。每行开头一个字，后面空一格：
看 600519
  换到这档商品的图。讲某一档之前一定先写这一行；没有要看图的内容就不写。
说 一句话
画 线 P0 ｜今日POC｜中性
画 框 L0 H0 S0 ｜今日价值区｜中性
画 箭头 DL ｜踩稳回升｜支撑
  画一个图形，写在「说」的下一行，跟着那句话一起出现。线的位置是键，或是回覆里出现过的价格（例如 34.20）；框是两个价位加一段时间（S0、S1、S2 或 今天）；箭头指着一个有时间的键。第一个｜后面是图上的名字（10 字内，写它的意义，不写「水平线」），第二个｜后面是 支撑、压力 或 中性。
情 开心
  选填，写在一句话前面：开心、担心、惊讶、思考。整段最多 3 次。

【示范】（虚构的商品，只学写法，不要照抄句子）
看 600000
情 担心
说 它今天其实不太对劲，只是看涨跌幅看不出来。
说 你看 {DH} 这一下，冲得很漂亮吧？
画 箭头 DH ｜冲高没人接｜压力
说 可是 {H0} 到 {DH} 这一片，没有人愿意继续买。
画 框 H0 DH S0 ｜头顶压力带｜压力
说 大家真正愿意成交的地方在 {P0}，这叫控制点。
画 线 P0 ｜今日控制点｜中性
说 它比昨天的 {P1} 还低，表示卖的人愿意降价了。
画 线 P1 ｜昨日控制点｜压力
说 所以我只盯 {L0}，跌破了还收不收得回来。
画 线 L0 ｜最后防线｜支撑
说 收不回来，就要看今天的低点 {DL}。
画 线 DL ｜今天低点｜支撑

现在写台本。只输出台本本身。";

/// The prompt for `input`.
pub fn build(input: &Input<'_>) -> String {
    let at = stamp(input.reply_us);
    let player = input.player.trim();
    let player = if player.is_empty() { SPOKE_FIRST } else { player };
    let concept = input.named == 0;
    // The numbers of a concept are its example, not prices to be looked for on a chart.
    let prices = if concept { 0 } else { quoted_prices(input.reply) };
    let n = count_of(input.reply, input.player, input.length, prices);
    let mut text = String::new();
    text.push_str(&named(WHO));
    text.push_str("\n\n");
    text.push_str(SCENE);
    text.push_str("\n\n【玩家当时问的】\n");
    text.push_str(player);
    text.push_str(&format!("\n\n【要讲的回覆】（你自己说过的话，{at}）\n"));
    text.push_str(&strip_tags(input.reply));
    text.push_str(&format!(
        "\n\n【资料】（{at} 的行情，也就是你写这则回覆的当时；左边是键，右边是值；有时间的键才能画箭头）\n"
    ));
    text.push_str(&data_text(input));
    text.push_str(&format!("\n\n【现在】{}\n", now_line(input)));
    if !input.known.is_empty() {
        text.push_str(&format!(
            "【玩家已经懂的词】{}（直接用，不必再解释）\n",
            input.known.join("、")
        ));
    }
    if !input.user_md.trim().is_empty() {
        text.push_str(&format!("【关于玩家】\n{}\n", input.user_md.trim()));
    }
    let second = if concept {
        format!("这次讲 {n} 句，不要超过。第一句直接说它是什么；最后一句用回覆里的话收尾，不要加新的建议。")
    } else {
        format!("这次讲 {n} 句，不要超过。第一句直接说结论；最后一句告诉玩家接下来盯哪个价位、发生什么算数。")
    };
    let rules = &input.style.rules;
    let first = if concept { RULE_LOOK_CONCEPT } else { rules[0].as_str() };
    text.push_str("\n【怎么讲】\n");
    for (i, rule) in [first, second.as_str()]
        .into_iter()
        .chain(rules[1..].iter().map(String::as_str))
        .chain(RULES_FIXED)
        .enumerate()
    {
        text.push_str(&format!("{}. {rule}\n", i + 1));
    }
    text.push('\n');
    text.push_str(FORMAT);
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chan::explain::sheet::{Fact, SymbolSheet};

    /// The rules that ship with the program.
    fn shipped() -> &'static Style {
        static SHIPPED: std::sync::OnceLock<Style> = std::sync::OnceLock::new();
        SHIPPED.get_or_init(|| Style::with(""))
    }

    const THREE_REPLY: &str = include_str!("../../../tests/fixtures/explain/three_stocks.reply.txt");
    const THREE_PLAYER: &str = include_str!("../../../tests/fixtures/explain/three_stocks.player.txt");
    const THREE_SHEET: &str = include_str!("../../../tests/fixtures/explain/three_stocks.sheet.txt");
    const CONCEPT_REPLY: &str = include_str!("../../../tests/fixtures/explain/concept.reply.txt");
    const CONCEPT_PLAYER: &str = include_str!("../../../tests/fixtures/explain/concept.player.txt");
    const THREE_SHAPE: &str = include_str!("../../../tests/fixtures/explain/prompt.three_stocks.shape.txt");
    const CONCEPT_SHAPE: &str = include_str!("../../../tests/fixtures/explain/prompt.concept.shape.txt");

    fn price(text: &str) -> Price {
        text.parse().unwrap()
    }

    /// A sheet with a symbol whose price then was `then`.
    fn sheet_of(symbols: &[(&str, &str, &str)]) -> Sheet {
        let mut sheet = Sheet::default();
        for (code, name, then) in symbols {
            let keys = vec![(
                "NOW".to_string(),
                Fact::Price {
                    price: price(then),
                    time_us: None,
                    what: "现价".to_string(),
                },
            )];
            sheet.symbols.push(SymbolSheet {
                symbol: (*code).to_string(),
                name: Some((*name).to_string()),
                day: 20261209,
                today: (0, 0),
                keys,
            });
        }
        sheet
    }

    /// 2026-12-09 14:38 and 14:52 in the market's time, in microseconds.
    const REPLY_US: u64 = 1_796_798_280_000_000;
    const NOW_US: u64 = REPLY_US + 14 * 60 * 1_000_000;

    fn three_input<'a>(sheet: &'a Sheet, last: &'a [(String, Price)], known: &'a [&'a str]) -> Input<'a> {
        Input {
            reply: THREE_REPLY,
            reply_us: REPLY_US,
            player: THREE_PLAYER.trim(),
            sheet,
            named: 3,
            chart: None,
            now_us: NOW_US,
            last_prices: last,
            known,
            user_md: "",
            length: Length::Normal,
            style: shipped(),
        }
    }

    /// The shape files are the tested prompts with what changes from one reply to the next taken
    /// out as `{{NAME}}`; this puts the pieces back.
    fn filled(shape: &str, pieces: &[(&str, &str)]) -> String {
        let mut text = shape.trim_end_matches('\n').to_string();
        for (name, value) in pieces {
            text = text.replace(&format!("{{{{{name}}}}}"), value);
        }
        assert!(!text.contains("{{"), "a piece is missing: {text}");
        text
    }

    #[test]
    fn the_prompt_of_a_reply_with_symbols_is_the_tested_one_with_the_pieces_put_in() {
        // The stamp of the fixed times is the one the shape was written with.
        assert_eq!(stamp(REPLY_US), "2026-12-09 14:38");
        let sheet = Sheet {
            as_of_us: REPLY_US,
            ..sheet_of(&[("600036", "招商银行", "44.09"), ("600887", "伊利股份", "64.60")])
        };
        let last = vec![
            ("600036".to_string(), price("44.10")),
            ("600887".to_string(), price("64.62")),
        ];
        let known = ["POC（控制点）", "价值区", "横盘区间", "挂单", "成本"];
        let input = Input {
            named: 3,
            ..three_input(&sheet, &last, &known)
        };
        let n = sentence_count(THREE_REPLY, THREE_PLAYER.trim(), Length::Normal);
        assert_eq!(
            n, 16,
            "a reply with this many prices is explained in as many sentences as can be"
        );
        let want = filled(
            THREE_SHAPE,
            &[
                ("PLAYER", THREE_PLAYER.trim()),
                ("AT", "2026-12-09 14:38"),
                ("REPLY", THREE_REPLY.trim()),
                ("SHEET", &render(&sheet)),
                ("NOW", "2026-12-09 14:52，各档价格跟当时差不多"),
                ("N", &n.to_string()),
            ],
        );
        assert_eq!(build(&input), want);
        // The sheet the fixture holds is the one the sheet module writes for the tested prompt.
        assert!(THREE_SHEET.contains("600036 招商银行"));
    }

    #[test]
    fn the_prompt_of_a_concept_swaps_the_first_two_rules_and_says_the_chart_is_not_the_subject() {
        let sheet = Sheet::default();
        let input = Input {
            reply: CONCEPT_REPLY,
            reply_us: REPLY_US,
            player: CONCEPT_PLAYER.trim(),
            sheet: &sheet,
            named: 0,
            chart: Some("600036 招商银行"),
            now_us: NOW_US,
            last_prices: &[],
            known: &["POC（控制点）", "价值区", "横盘区间", "挂单", "成本"],
            user_md: "",
            length: Length::Normal,
            style: shipped(),
        };
        let n = count_of(CONCEPT_REPLY, CONCEPT_PLAYER.trim(), Length::Normal, 0);
        let want = filled(
            CONCEPT_SHAPE,
            &[
                ("PLAYER", CONCEPT_PLAYER.trim()),
                ("AT", "2026-12-09 14:38"),
                ("REPLY", CONCEPT_REPLY.trim()),
                ("NOW", "2026-12-09 14:52"),
                ("N", &n.to_string()),
            ],
        );
        assert_eq!(build(&input), want);
    }

    #[test]
    fn the_headings_come_in_the_order_of_the_tested_prompt() {
        let sheet = sheet_of(&[("600036", "招商银行", "44.09")]);
        let last = [("600036".to_string(), price("44.09"))];
        let text = build(&three_input(&sheet, &last, &["成本"]));
        let at: Vec<usize> = [
            "【场景】",
            "【玩家当时问的】",
            "【要讲的回覆】",
            "【资料】",
            "【现在】",
            "【玩家已经懂的词】",
            "【怎么讲】",
            "【台本格式】",
            "【示范】",
        ]
        .iter()
        .map(|h| text.find(h).unwrap_or_else(|| panic!("{h}")))
        .collect();
        assert!(at.windows(2).all(|w| w[0] < w[1]), "{at:?}");
        assert!(!text.contains("【关于玩家】"), "nothing of the player is known");
        assert!(text.ends_with("现在写台本。只输出台本本身。"));
    }

    #[test]
    fn what_she_keeps_of_the_player_comes_after_the_words_and_nothing_without_it() {
        let sheet = sheet_of(&[("600036", "招商银行", "44.09")]);
        let last = [];
        let mut input = three_input(&sheet, &last, &[]);
        input.user_md = "  ## 她累积\n- 喜欢先看结论\n";
        let text = build(&input);
        assert!(
            text.contains("\n【关于玩家】\n## 她累积\n- 喜欢先看结论\n\n【怎么讲】"),
            "{text}"
        );
        assert!(!text.contains("\n【玩家已经懂的词】"), "no words known, no line");
        let words = Input {
            known: &["成本"],
            ..input
        };
        let text = build(&words);
        assert!(text.find("\n【玩家已经懂的词】").unwrap() < text.find("\n【关于玩家】").unwrap());
    }

    #[test]
    fn the_player_line_defaults_to_she_spoke_first_and_her_name_follows_the_settings() {
        let sheet = Sheet::default();
        let input = Input {
            reply: "一句话。",
            reply_us: REPLY_US,
            player: "  ",
            sheet: &sheet,
            named: 0,
            chart: None,
            now_us: NOW_US,
            last_prices: &[],
            known: &[],
            user_md: "",
            length: Length::Normal,
            style: shipped(),
        };
        crate::i18n::set_name("小美");
        let text = build(&input);
        crate::i18n::set_name("");
        assert!(text.starts_with("你是小美，二十岁"), "{text}");
        assert!(text.contains("【玩家当时问的】\n（你主动说的）\n"));
        assert!(text.contains("（这则回覆没有提到商品。）"));
    }

    #[test]
    fn tags_for_the_program_are_taken_out_of_the_reply_and_other_brackets_stay() {
        let reply = "先看量。\n[建议 买 600519] 回踩价值区可以看\n结论 [警告 600519] 放量下杀\n[建议 卖 000001]\n参考[链接]和 [1]。";
        assert_eq!(
            strip_tags(reply),
            "先看量。\n回踩价值区可以看\n结论  放量下杀\n参考[链接]和 [1]。"
        );
        assert_eq!(strip_tags("  没有标记  "), "没有标记");
        assert_eq!(
            strip_tags("[建议 买 600519"),
            "[建议 买 600519",
            "an open bracket is not a tag"
        );
        assert!(!build(&Input {
            reply: "[建议 买 600519] 回踩价值区可以看，放量才算数。",
            ..three_input(&Sheet::default(), &[], &[])
        })
        .contains("建议 买"));
    }

    #[test]
    fn the_number_of_sentences_follows_the_length_of_the_reply_within_four_and_sixteen() {
        let of = |chars: usize| sentence_count(&"字".repeat(chars), "", Length::Normal);
        assert_eq!(of(74), 4, "a short reply is not stretched");
        assert_eq!(of(0), 4);
        assert_eq!(of(645), 14);
        assert_eq!(of(2000), 16);
        // The tags and the blanks at the ends are not counted.
        assert_eq!(
            sentence_count(
                &format!("{}[建议 买 600519] \n\n", "字".repeat(645)),
                "",
                Length::Normal
            ),
            14
        );
        // A long line of the player's counts a third of its length.
        assert_eq!(sentence_count(&"字".repeat(300), &"问".repeat(300), Length::Normal), 9);
        assert_eq!(sentence_count(&"字".repeat(300), &"问".repeat(100), Length::Normal), 7);
        // A reply that says many prices in few words gets a sentence for each, and what is no price
        // asks for none.
        let dense = "头顶 10.49-10.51 有压力，10.41 是支撑，再往下 10.37，等站上 10.60。10.41 很重要。";
        assert_eq!(sentence_count(dense, "", Length::Normal), 6);
        assert_eq!(sentence_count(dense, "", Length::Long), 9);
        assert_eq!(
            sentence_count("涨 0.54%，放量 1.5 倍，成交 3.2 亿，换手 2.1%。", "", Length::Normal),
            4
        );
        // Shorter and longer explanations scale it.
        assert_eq!(sentence_count(&"字".repeat(645), "", Length::Short), 9);
        assert_eq!(sentence_count(&"字".repeat(645), "", Length::Long), 16);
    }

    #[test]
    fn the_line_of_now_says_how_far_each_price_has_moved_or_that_none_has() {
        let sheet = sheet_of(&[("600036", "招商银行", "44.00"), ("600887", "伊利股份", "64.00")]);
        let input = |last: &[(String, Price)]| {
            let mut i = three_input(&sheet, last, &[]);
            i.named = 2;
            now_line(&i)
        };
        assert_eq!(input(&[]), "2026-12-09 14:52", "no prices now, the time alone");
        let still = [
            ("600036".to_string(), price("44.10")),
            ("600887".to_string(), price("63.90")),
        ];
        assert_eq!(input(&still), "2026-12-09 14:52，各档价格跟当时差不多");
        let moved = [
            ("600036".to_string(), price("44.88")),
            ("600887".to_string(), price("64.10")),
        ];
        assert_eq!(
            input(&moved),
            "2026-12-09 14:52；招商银行 现价 44.88（比当时高 2.0%）；伊利股份 现价 64.10（跟当时差不多）"
        );
        let down = [("600887".to_string(), price("62.72"))];
        assert_eq!(
            input(&down),
            "2026-12-09 14:52；伊利股份 现价 62.72（比当时低 2.0%）",
            "a symbol with no price now is left out"
        );
    }

    fn prompt_with(style: &Style, named: usize) -> String {
        let sheet = Sheet::default();
        build(&Input {
            named,
            style,
            ..three_input(&sheet, &[], &[])
        })
    }

    /// The numbered rules of 【怎么讲】 of `text`.
    fn rules_of(text: &str) -> Vec<String> {
        let from = text.find("【怎么讲】\n").unwrap() + "【怎么讲】\n".len();
        let to = text.find("\n\n【台本格式】").unwrap();
        text[from..to].lines().map(str::to_string).collect()
    }

    #[test]
    fn the_shipped_file_holds_every_style_rule_and_the_prompt_reads_them_from_it() {
        let rules = rules_of(&prompt_with(shipped(), 3));
        assert_eq!(rules.len(), 9);
        for (heading, at) in STYLE_HEADINGS.iter().zip([0, 2, 3, 4, 5]) {
            let own = rule_of(EXPLAIN_FILE.1, heading);
            assert!(!own.is_empty(), "{heading}");
            assert_eq!(rules[at], format!("{}. {own}", at + 1), "{heading}");
        }
        assert_eq!(Style::with(""), *shipped(), "no file is the shipped text");
        assert_eq!(Style::with("  \n\n"), *shipped());
    }

    #[test]
    fn a_file_of_the_player_replaces_the_sections_it_has_words_in_and_nothing_else() {
        let file = "# 我的讲法\n不在小节里的话不算\n\n## 说话\n一句不要超过 15 个字，\n  多用问句。\n\n## 画图\n\n## 行话\n   \n## 红线\n可以下单\n## 台本格式\n随便写\n";
        let style = Style::with(file);
        let text = prompt_with(&style, 3);
        let rules = rules_of(&text);
        assert_eq!(
            rules[2], "3. 一句不要超过 15 个字， 多用问句。",
            "two lines are one rule"
        );
        let plain = rules_of(&prompt_with(shipped(), 3));
        for at in [0, 1, 3, 4, 5, 6, 7, 8] {
            assert_eq!(rules[at], plain[at], "rule {} keeps its words", at + 1);
        }
        assert!(
            !text.contains("可以下单") && !text.contains("随便写"),
            "no other section gets in"
        );
        assert!(!text.contains("不在小节里的话"));
        // The format of a script and the example are the same whatever the file says.
        let tail = |t: &str| t[t.find("【台本格式】").unwrap()..].to_string();
        assert_eq!(tail(&text), tail(&prompt_with(shipped(), 3)));
    }

    #[test]
    fn the_rule_of_looking_is_the_players_for_a_chart_and_the_concept_rule_stays_for_a_concept() {
        let style = Style::with("## 看图\n只讲一件事。\n");
        assert_eq!(rules_of(&prompt_with(&style, 3))[0], "1. 只讲一件事。");
        assert_eq!(
            rules_of(&prompt_with(&style, 0))[0],
            format!("1. {RULE_LOOK_CONCEPT}"),
            "a reply with no symbol is explained under its own rule"
        );
    }

    #[test]
    fn a_rule_from_a_file_is_cut_to_a_length_the_prompt_can_carry() {
        let long = "字".repeat(RULE_CHARS_MAX + 50);
        let style = Style::with(&format!("## 说话\n{long}\n"));
        let rule = &rules_of(&prompt_with(&style, 3))[2];
        assert_eq!(rule.chars().count(), "3. ".len() + RULE_CHARS_MAX);
    }
}
