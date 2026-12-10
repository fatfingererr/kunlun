//! The Markdown her replies come in, drawn as she means it: bold, italic, struck-out and code words,
//! headings, lists, quotes, code blocks, rules and tables. A reply is read again at every draw, so
//! one still coming in shows each mark as soon as it closes; a mark left open shows as typed.
//! Underscores are never marks, since codes and names hold them. Bold words are drawn in the
//! strong text colour: the embedded font has no bold face.

use egui::text::{LayoutJob, TextFormat};
use egui::{Color32, FontId, Id, Label, RichText, Stroke, TextStyle, Ui};
use kunlun_trading_app::theme;

/// The marks on a run of words.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Marks {
    pub strong: bool,
    pub em: bool,
    pub strike: bool,
    pub code: bool,
}

/// A run of words with the same marks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    pub text: String,
    pub marks: Marks,
}

/// A piece of a reply, as it is drawn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Block {
    /// Lines of words; each line break of the reply is kept.
    Text(Vec<Span>),
    /// A heading (`#` to `######`).
    Heading(Vec<Span>),
    /// A list item: how deep it sits (0 at the top), its mark ([`BULLET`] or the number as
    /// written) and its words.
    Item {
        depth: usize,
        marker: String,
        spans: Vec<Span>,
    },
    /// A quoted line (`>`).
    Quote(Vec<Span>),
    /// A fenced code block, as written.
    Code(String),
    /// A rule (`---`).
    Rule,
    /// A table: the cells of its head row, then of each row.
    Table {
        head: Vec<Vec<Span>>,
        rows: Vec<Vec<Vec<Span>>>,
    },
    /// One or more blank lines.
    Gap,
}

/// The mark of a list item without a number.
pub const BULLET: &str = "•";

/// The pieces of `text`.
pub fn blocks(text: &str) -> Vec<Block> {
    let lines: Vec<&str> = text.lines().collect();
    let mut out: Vec<Block> = Vec::new();
    // The indents of the list levels open, the outermost first.
    let mut levels: Vec<usize> = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        let body = line.trim_start();
        let indent = indent_of(line);
        i += 1;
        if body.trim().is_empty() {
            if !out.is_empty() && out.last() != Some(&Block::Gap) {
                out.push(Block::Gap);
            }
            continue;
        }
        if let Some(fence) = fence_of(body) {
            let mut code = Vec::new();
            while i < lines.len() && !lines[i].trim_start().starts_with(fence) {
                code.push(lines[i]);
                i += 1;
            }
            i += 1;
            out.push(Block::Code(code.join("\n")));
            levels.clear();
            continue;
        }
        if lines
            .get(i)
            .is_some_and(|next| line.contains('|') && is_separator(next))
        {
            i += 1;
            let mut rows = Vec::new();
            while i < lines.len() && lines[i].contains('|') {
                rows.push(cells(lines[i]));
                i += 1;
            }
            out.push(Block::Table {
                head: cells(line),
                rows,
            });
            levels.clear();
            continue;
        }
        if is_rule(body) {
            out.push(Block::Rule);
            levels.clear();
            continue;
        }
        if let Some(words) = heading(body) {
            out.push(Block::Heading(spans(words)));
            levels.clear();
            continue;
        }
        if let Some((marker, words)) = item(body) {
            while levels.last().is_some_and(|&l| l > indent) {
                levels.pop();
            }
            if levels.last().is_none_or(|&l| l < indent) {
                levels.push(indent);
            }
            out.push(Block::Item {
                depth: levels.len() - 1,
                marker,
                spans: spans(words),
            });
            continue;
        }
        if let Some(words) = body.strip_prefix('>') {
            out.push(Block::Quote(spans(words.trim_start())));
            levels.clear();
            continue;
        }
        match out.last_mut() {
            // An indented line under a list item goes on with the item.
            Some(Block::Item { spans: words, .. }) if indent > 0 => next_line(words, body),
            Some(Block::Text(words)) => next_line(words, body),
            _ => {
                levels.clear();
                out.push(Block::Text(spans(body)));
            }
        }
    }
    while out.last() == Some(&Block::Gap) {
        out.pop();
    }
    out
}

/// The runs of words of one line.
pub fn spans(line: &str) -> Vec<Span> {
    let chars: Vec<char> = line.chars().collect();
    let mut out = Vec::new();
    inline(&chars, Marks::default(), &mut out);
    out
}

/// What a pair of marks sets on the words between them.
type SetMark = fn(&mut Marks);

/// The pairs of marks that set a mark on the words between them, the longer first.
const PAIRS: [(&str, SetMark); 3] = [
    ("**", |m| m.strong = true),
    ("~~", |m| m.strike = true),
    ("*", |m| m.em = true),
];

fn inline(chars: &[char], marks: Marks, out: &mut Vec<Span>) {
    let mut buf = String::new();
    let mut i = 0;
    'scan: while i < chars.len() {
        let c = chars[i];
        if c == '\\' && chars.get(i + 1).is_some_and(char::is_ascii_punctuation) {
            buf.push(chars[i + 1]);
            i += 2;
            continue;
        }
        if c == '`' {
            if let Some(end) = (i + 2..chars.len()).find(|&k| chars[k] == '`') {
                push(out, &mut buf, marks);
                out.push(Span {
                    text: chars[i + 1..end].iter().collect(),
                    marks: Marks { code: true, ..marks },
                });
                i = end + 1;
                continue;
            }
        }
        for (pair, set) in PAIRS {
            let d: Vec<char> = pair.chars().collect();
            let single = d.len() == 1;
            let opens = at(chars, i, &d)
                && chars
                    .get(i + d.len())
                    .is_some_and(|n| !n.is_whitespace() && (!single || *n != d[0]));
            if let Some(end) = opens.then(|| closing(chars, i + d.len(), &d)).flatten() {
                push(out, &mut buf, marks);
                let mut inner = marks;
                set(&mut inner);
                inline(&chars[i + d.len()..end], inner, out);
                i = end + d.len();
                continue 'scan;
            }
        }
        buf.push(c);
        i += 1;
    }
    push(out, &mut buf, marks);
}

/// Where the pair `d` opened just before `from` closes: after at least one character, right after
/// one that is not a space. A single mark next to another of its kind does not close; a pair in a
/// longer run closes at the run's end (`**很 *重要***`).
fn closing(chars: &[char], from: usize, d: &[char]) -> Option<usize> {
    let single = d.len() == 1;
    let last = chars.len().checked_sub(d.len())?;
    let mut k = (from + 1..=last).find(|&k| {
        at(chars, k, d)
            && !chars[k - 1].is_whitespace()
            && !(single && (chars[k - 1] == d[0] || chars.get(k + 1) == Some(&d[0])))
    })?;
    while !single && chars.get(k + d.len()) == Some(&d[0]) {
        k += 1;
    }
    Some(k)
}

fn at(chars: &[char], i: usize, d: &[char]) -> bool {
    chars.get(i..i + d.len()) == Some(d)
}

/// Adds the words gathered to the runs, joining them to the last run when it has the same marks.
fn push(out: &mut Vec<Span>, buf: &mut String, marks: Marks) {
    if buf.is_empty() {
        return;
    }
    let text = std::mem::take(buf);
    match out.last_mut() {
        Some(last) if last.marks == marks => last.text.push_str(&text),
        _ => out.push(Span { text, marks }),
    }
}

/// Adds a line break and the words of `line` to `words`.
fn next_line(words: &mut Vec<Span>, line: &str) {
    let mut buf = String::from("\n");
    push(words, &mut buf, Marks::default());
    for s in spans(line) {
        let mut text = s.text;
        push(words, &mut text, s.marks);
    }
}

/// The width of the spaces before a line, a tab counted as four.
fn indent_of(line: &str) -> usize {
    line.chars()
        .take_while(|c| c.is_whitespace())
        .map(|c| if c == '\t' { 4 } else { 1 })
        .sum()
}

fn fence_of(body: &str) -> Option<&'static str> {
    ["```", "~~~"].into_iter().find(|f| body.starts_with(f))
}

/// `| --- | :--: |`: the line under a table's head.
fn is_separator(line: &str) -> bool {
    let line = line.trim();
    line.contains('|')
        && line.trim_matches('|').split('|').all(|cell| {
            let cell = cell.trim();
            cell.contains('-') && cell.chars().all(|c| c == '-' || c == ':')
        })
}

fn cells(line: &str) -> Vec<Vec<Span>> {
    let line = line.trim();
    let line = line.strip_prefix('|').unwrap_or(line);
    let line = line.strip_suffix('|').unwrap_or(line);
    line.split('|').map(|cell| spans(cell.trim())).collect()
}

/// `---`, `***` or `___`, spaces allowed between.
fn is_rule(body: &str) -> bool {
    let marks: Vec<char> = body.chars().filter(|c| !c.is_whitespace()).collect();
    marks.len() >= 3 && ['-', '*', '_'].iter().any(|m| marks.iter().all(|c| c == m))
}

/// The words of a heading: one to six `#` and a space before them.
fn heading(body: &str) -> Option<&str> {
    let hashes = body.chars().take_while(|&c| c == '#').count();
    let rest = body.get(hashes..)?;
    if !(1..=6).contains(&hashes) || !rest.starts_with(' ') {
        return None;
    }
    Some(rest.trim().trim_end_matches('#').trim_end())
}

/// The mark and the words of a list item: `- `, `* `, `+ `, or a number with `.` or `)`.
fn item(body: &str) -> Option<(String, &str)> {
    for bullet in ["- ", "* ", "+ "] {
        if let Some(rest) = body.strip_prefix(bullet) {
            return Some((BULLET.to_string(), rest.trim_start()));
        }
    }
    let digits = body.chars().take_while(char::is_ascii_digit).count();
    if !(1..=3).contains(&digits) {
        return None;
    }
    let rest = &body[digits..];
    let punct = rest.chars().next().filter(|c| matches!(c, '.' | ')'))?;
    let words = rest[1..].strip_prefix(' ')?;
    Some((format!("{}{punct}", &body[..digits]), words.trim_start()))
}

/// The fonts and colours the pieces are drawn in.
pub struct Look {
    body: FontId,
    mono: FontId,
    text: Color32,
    strong: Color32,
    code_bg: Color32,
}

impl Look {
    /// How the pieces look in `ui`.
    pub fn of(ui: &Ui) -> Self {
        let v = ui.visuals();
        Self {
            body: TextStyle::Body.resolve(ui.style()),
            mono: TextStyle::Monospace.resolve(ui.style()),
            text: v.text_color(),
            strong: v.strong_text_color(),
            code_bg: v.code_bg_color,
        }
    }

    /// Appends `spans` to `job` in `color`, the first `space` points after what is there.
    pub fn append(&self, job: &mut LayoutJob, spans: &[Span], color: Color32, space: f32) {
        for (n, s) in spans.iter().enumerate() {
            let space = if n == 0 { space } else { 0.0 };
            job.append(&s.text, space, self.format(s.marks, color));
        }
    }

    fn format(&self, m: Marks, color: Color32) -> TextFormat {
        let color = if m.strong { self.strong } else { color };
        TextFormat {
            font_id: if m.code { self.mono.clone() } else { self.body.clone() },
            color,
            italics: m.em,
            strikethrough: if m.strike {
                Stroke::new(1.0_f32, color)
            } else {
                Stroke::NONE
            },
            background: if m.code { self.code_bg } else { Color32::TRANSPARENT },
            ..Default::default()
        }
    }

    /// A job of `spans` in `color`, with the speaker's name before them when `lead` is given.
    fn job(&self, lead: Option<(&str, Color32)>, spans: &[Span], color: Color32) -> LayoutJob {
        let mut job = LayoutJob::default();
        let mut space = 0.0;
        if let Some((name, c)) = lead {
            job.append(name, 0.0, self.format(Marks::default(), c));
            space = 6.0;
        }
        self.append(&mut job, spans, color, space);
        job
    }
}

/// `spans`, all bold.
fn all_strong(spans: &[Span]) -> Vec<Span> {
    spans
        .iter()
        .map(|s| Span {
            text: s.text.clone(),
            marks: Marks {
                strong: true,
                ..s.marks
            },
        })
        .collect()
}

/// How far each list level sits in from the one above.
const INDENT: f32 = 14.0;
/// The room a blank line leaves.
const GAP: f32 = 4.0;

/// Draws `blocks`, the speaker's name and colour `lead` before the first line: in front of it when
/// it is words, on a line of its own otherwise. `id` tells the tables of one reply from another's.
pub fn show(ui: &mut Ui, blocks: &[Block], lead: Option<(&str, Color32)>, id: Id) {
    let look = Look::of(ui);
    let mut lead = lead;
    if let Some((name, color)) = lead {
        if !matches!(blocks.first(), Some(Block::Text(_) | Block::Heading(_))) {
            ui.label(RichText::new(name).color(color));
            lead = None;
        }
    }
    for (n, block) in blocks.iter().enumerate() {
        match block {
            Block::Text(spans) => {
                ui.add(Label::new(look.job(lead.take(), spans, look.text)).wrap());
            }
            Block::Heading(spans) => {
                ui.add(Label::new(look.job(lead.take(), &all_strong(spans), look.text)).wrap());
            }
            Block::Item { depth, marker, spans } => {
                ui.horizontal_top(|ui| {
                    ui.add_space(*depth as f32 * INDENT);
                    ui.label(RichText::new(marker).color(theme::HINT));
                    ui.add(Label::new(look.job(None, spans, look.text)).wrap());
                });
            }
            Block::Quote(spans) => {
                ui.horizontal_top(|ui| {
                    ui.add_space(INDENT / 2.0);
                    ui.add(Label::new(look.job(None, spans, theme::HINT)).wrap());
                });
            }
            Block::Code(code) => {
                egui::Frame::new()
                    .fill(look.code_bg)
                    .inner_margin(6.0)
                    .corner_radius(3.0)
                    .show(ui, |ui| {
                        ui.add(Label::new(RichText::new(code).monospace()).wrap());
                    });
            }
            Block::Rule => {
                ui.separator();
            }
            Block::Table { head, rows } => {
                egui::ScrollArea::horizontal()
                    .id_salt(id.with(("scroll", n)))
                    .show(ui, |ui| {
                        egui::Grid::new(id.with(("table", n))).striped(true).show(ui, |ui| {
                            for cell in head {
                                ui.label(look.job(None, &all_strong(cell), look.text));
                            }
                            ui.end_row();
                            for row in rows {
                                for cell in row {
                                    ui.label(look.job(None, cell, look.text));
                                }
                                ui.end_row();
                            }
                        });
                    });
            }
            Block::Gap => {
                ui.add_space(GAP);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(spans: &[Span]) -> String {
        spans.iter().map(|s| s.text.as_str()).collect()
    }

    fn s(text: &str) -> Span {
        Span {
            text: text.into(),
            marks: Marks::default(),
        }
    }

    fn b(text: &str) -> Span {
        Span {
            text: text.into(),
            marks: Marks {
                strong: true,
                ..Marks::default()
            },
        }
    }

    #[test]
    fn bold_italic_struck_and_code_words_are_marked_and_their_marks_dropped() {
        assert_eq!(
            spans("**格力电器 000651**（持仓）"),
            vec![b("格力电器 000651"), s("（持仓）")]
        );
        let words = spans("先 *看* ~~买~~ `600519` **很 *重要***");
        assert_eq!(plain(&words), "先 看 买 600519 很 重要");
        assert!(words.iter().any(|w| w.text == "看" && w.marks.em));
        assert!(words.iter().any(|w| w.text == "买" && w.marks.strike));
        assert!(words.iter().any(|w| w.text == "600519" && w.marks.code));
        assert!(words.iter().any(|w| w.text == "重要" && w.marks.em && w.marks.strong));
    }

    #[test]
    fn marks_left_open_or_with_spaces_inside_show_as_typed() {
        assert_eq!(spans("**还没写完"), vec![s("**还没写完")]);
        assert_eq!(spans("2 * 3 * 4"), vec![s("2 * 3 * 4")]);
        assert_eq!(spans("** 空格 **"), vec![s("** 空格 **")]);
        assert_eq!(spans("单号 N_chan_0600519"), vec![s("单号 N_chan_0600519")]);
        assert_eq!(spans(r"\*不是斜体\*"), vec![s("*不是斜体*")]);
        assert_eq!(spans("12.30~12.40"), vec![s("12.30~12.40")]);
    }

    #[test]
    fn a_reply_with_bold_heads_and_lists_reads_as_its_pieces() {
        let reply = "**格力电器 000651**（持仓 2.00万股 @ 40.10，现 40.20）\n\
                     - 挂 40.10 / 40.00 接\n\
                     - 放量站上 40.50 才小追\n\
                     \n\
                     **节奏**：每单 1–2 万股";
        let got = blocks(reply);
        assert_eq!(got.len(), 5);
        assert_eq!(
            got[0],
            Block::Text(vec![b("格力电器 000651"), s("（持仓 2.00万股 @ 40.10，现 40.20）")])
        );
        assert_eq!(
            got[1],
            Block::Item {
                depth: 0,
                marker: BULLET.into(),
                spans: vec![s("挂 40.10 / 40.00 接")]
            }
        );
        assert!(matches!(got[2], Block::Item { .. }));
        assert_eq!(got[3], Block::Gap);
        assert_eq!(got[4], Block::Text(vec![b("节奏"), s("：每单 1–2 万股")]));
    }

    #[test]
    fn lines_of_words_stay_one_piece_with_their_breaks() {
        assert_eq!(
            blocks("第一行\n**第二**行"),
            vec![Block::Text(vec![s("第一行\n"), b("第二"), s("行")])]
        );
        assert_eq!(blocks("\n\n只有一行\n\n\n"), vec![Block::Text(vec![s("只有一行")])]);
    }

    #[test]
    fn lists_nest_by_their_indent_and_keep_their_numbers() {
        let got = blocks("1. 先看\n    - 量\n    - 价\n2) 再买\n  接着说");
        let marks: Vec<(usize, String)> = got
            .iter()
            .filter_map(|b| match b {
                Block::Item { depth, marker, .. } => Some((*depth, marker.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(
            marks,
            vec![
                (0, "1.".to_string()),
                (1, BULLET.to_string()),
                (1, BULLET.to_string()),
                (0, "2)".to_string())
            ]
        );
        assert!(matches!(&got[3], Block::Item { spans, .. } if plain(spans) == "再买\n接着说"));
        assert_eq!(blocks("-0.5% 不是列表"), vec![Block::Text(vec![s("-0.5% 不是列表")])]);
    }

    #[test]
    fn headings_quotes_rules_code_and_tables_are_read() {
        let got = blocks(
            "## 计划 ##\n> 别追高\n---\n```\nbuy 100\n```\n| 代码 | 价 |\n|---|:-:|\n| 600519 | **1500** |\n后面",
        );
        assert_eq!(got[0], Block::Heading(vec![s("计划")]));
        assert_eq!(got[1], Block::Quote(vec![s("别追高")]));
        assert_eq!(got[2], Block::Rule);
        assert_eq!(got[3], Block::Code("buy 100".into()));
        assert_eq!(
            got[4],
            Block::Table {
                head: vec![vec![s("代码")], vec![s("价")]],
                rows: vec![vec![vec![s("600519")], vec![b("1500")]]],
            }
        );
        assert_eq!(got[5], Block::Text(vec![s("后面")]));
        assert_eq!(blocks("#3 不是标题"), vec![Block::Text(vec![s("#3 不是标题")])]);
        assert_eq!(blocks("a | b\n不是表格"), vec![Block::Text(vec![s("a | b\n不是表格")])]);
    }

    #[test]
    fn every_piece_draws() {
        let ctx = egui::Context::default();
        let reply =
            "# 标题\n**粗** *斜* ~~删~~ `码`\n- 一\n  - 二\n> 引\n---\n```\ncode\n```\n|a|b|\n|-|-|\n|1|2|\n\n完";
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                show(ui, &blocks(reply), Some(("昆仑酱", Color32::GOLD)), Id::new("md"));
                show(ui, &blocks("- 先列表"), Some(("昆仑酱", Color32::GOLD)), Id::new("md2"));
            });
        });
    }
}
