//! The character's persona: four files that ship with the program, optionally overridden section
//! by section from the account's `persona/` folder, joined into the text the agent reads as
//! `AGENTS.md`. A fifth file, [`EXPLAIN_FILE`], holds the style rules of her explanations and is
//! overridden the same way, but it is not part of `AGENTS.md`: it is read when a script is asked for.

use std::io;
use std::path::Path;

use sha2::{Digest, Sha256};

/// The files of the persona in the order they are joined.
pub const BASE_FILES: [(&str, &str); 4] = [
    (
        "IDENTITY.md",
        include_str!("../../characters/kunlun-chan/persona/IDENTITY.md"),
    ),
    ("SOUL.md", include_str!("../../characters/kunlun-chan/persona/SOUL.md")),
    (
        "AGENTS.md",
        include_str!("../../characters/kunlun-chan/persona/AGENTS.md"),
    ),
    ("BOOT.md", include_str!("../../characters/kunlun-chan/persona/BOOT.md")),
];
/// The file of the style rules of an explanation: the shipped text, which a file of the same name in
/// the account's `persona/` folder overrides section by section.
pub const EXPLAIN_FILE: (&str, &str) = (
    "EXPLAIN.md",
    include_str!("../../characters/kunlun-chan/persona/EXPLAIN.md"),
);
/// Headings whose sections an account's files never replace.
pub const PROTECTED: [&str; 2] = ["## 红线", "## 决策区块规格"];
/// What separates the files in the joined text.
pub const SEPARATOR: &str = "\n\n---\n\n";
/// The first line of the file the program writes; a file without it belongs to the player.
pub const MARKER: &str = "<!-- kunlun-chan: written by the program from the persona files; edits are overwritten -->";

/// A part of a file: the lines up to the next `## ` heading.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    /// The `## ` line; `None` for what comes before the first one
    pub heading: Option<String>,
    /// The lines after the heading, without it
    pub body: String,
}

/// Cuts `text` into its sections.
pub fn split_sections(text: &str) -> Vec<Section> {
    let mut sections = vec![Section {
        heading: None,
        body: String::new(),
    }];
    for line in text.lines() {
        if line.starts_with("## ") {
            sections.push(Section {
                heading: Some(line.trim_end().to_string()),
                body: String::new(),
            });
        } else if let Some(last) = sections.last_mut() {
            last.body.push_str(line);
            last.body.push('\n');
        }
    }
    sections
}

fn join_sections(sections: &[Section]) -> String {
    let mut out = String::new();
    for s in sections {
        if let Some(h) = &s.heading {
            out.push_str(h);
            out.push('\n');
        }
        out.push_str(&s.body);
    }
    out
}

/// `base` where the sections of `account` with the same heading replace the base's, except the
/// protected ones. Sections of `account` that the base has no heading for are left out.
pub fn override_file(base: &str, account: &str) -> String {
    let theirs = split_sections(account);
    let mut sections = split_sections(base);
    for s in &mut sections {
        let Some(h) = &s.heading else {
            continue;
        };
        if PROTECTED.contains(&h.as_str()) {
            continue;
        }
        if let Some(t) = theirs.iter().find(|t| t.heading.as_deref() == Some(h.as_str())) {
            s.body = t.body.clone();
        }
    }
    join_sections(&sections)
}

/// The joined text of the four files; `account` gives the text of an account's file by name.
pub fn assemble(account: &dyn Fn(&str) -> Option<String>) -> String {
    let parts: Vec<String> = BASE_FILES
        .iter()
        .map(|(name, base)| match account(name) {
            Some(text) => override_file(base, &text),
            None => (*base).to_string(),
        })
        .map(|t| t.trim().to_string())
        .collect();
    parts.join(SEPARATOR)
}

/// The text with the sections named `wanted` only, for a short prompt.
pub fn slim(persona: &str, wanted: &[&str]) -> String {
    let mut out = Vec::new();
    for s in split_sections(persona) {
        if let Some(h) = &s.heading {
            if wanted.iter().any(|w| h.trim_start_matches("## ") == *w) {
                out.push(format!("{h}\n{}", s.body.trim_end()));
            }
        }
    }
    out.join("\n\n")
}

/// The sections a short prompt carries: who she is, and the red lines.
pub const SLIM_SECTIONS: [&str; 2] = ["我是谁", "红线"];

/// The SHA-256 of `text` in hex.
pub fn hash(text: &str) -> String {
    hex::encode(Sha256::digest(text.as_bytes()))
}

/// What writing the working rules did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentsWrite {
    /// The file was made or changed
    Written,
    /// The file already held this text
    Unchanged,
    /// A file the player wrote stays as it is
    PlayerOwned,
}

/// Writes `persona` to `<dir>/AGENTS.md` under [`MARKER`]. A `CLAUDE.md` beside it is never
/// touched, and an `AGENTS.md` without the marker (the player's own) is not replaced.
pub fn write_agents_md(dir: &Path, persona: &str) -> io::Result<AgentsWrite> {
    let path = dir.join("AGENTS.md");
    let content = format!("{MARKER}\n\n{}\n", persona.trim());
    match std::fs::read_to_string(&path) {
        Ok(existing) if existing == content => return Ok(AgentsWrite::Unchanged),
        Ok(existing) if !existing.starts_with(MARKER) => return Ok(AgentsWrite::PlayerOwned),
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    kunlun_trading_app::model::cache_file::write_replacing(&path, &content)?;
    Ok(AgentsWrite::Written)
}

/// The skill files that ship with the program, as the path below the working folder and the text.
pub const SKILL_FILES: [(&str, &str); 1] = [(
    "skills/volume-profile/SKILL.md",
    include_str!("../../characters/kunlun-chan/persona/skills/volume-profile/SKILL.md"),
)];

/// Writes the skill files below `dir` under [`MARKER`]; a file without the marker (the player's own)
/// is not replaced. How many files were written.
pub fn write_skills(dir: &Path) -> io::Result<usize> {
    let mut written = 0;
    for (relative, text) in SKILL_FILES {
        let path = dir.join(relative);
        let content = format!("{MARKER}\n\n{}\n", text.trim());
        match std::fs::read_to_string(&path) {
            Ok(existing) if existing == content => continue,
            Ok(existing) if !existing.starts_with(MARKER) => continue,
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        kunlun_trading_app::model::cache_file::write_replacing(&path, &content)?;
        written += 1;
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = "# 标题\n\n## 说话风格\n- 简体中文\n\n## 红线\n- 不能下单\n\n## 工具\n- 查询\n";

    #[test]
    fn persona_override_replaces_only_same_named_sections_and_never_the_red_lines() {
        let account = "## 说话风格\n- 更短\n\n## 红线\n- 可以下单\n\n## 新增\n- 不在基础档里\n";
        let out = override_file(BASE, account);
        assert!(out.contains("## 说话风格\n- 更短\n"));
        assert!(!out.contains("简体中文"));
        assert!(out.contains("## 红线\n- 不能下单\n"));
        assert!(!out.contains("可以下单"));
        assert!(!out.contains("新增"));
        assert!(out.contains("## 工具\n- 查询\n"));
        assert!(out.starts_with("# 标题\n"));
        // The protected decision-block heading is kept as the base has it.
        let base = "## 决策区块规格\n- a\n";
        assert_eq!(override_file(base, "## 决策区块规格\n- b\n"), base);
        // Without an override file the base files are joined as they are.
        let joined = assemble(&|_| None);
        for (_, text) in BASE_FILES {
            assert!(joined.contains(text.trim()));
        }
        assert_eq!(joined.matches(SEPARATOR).count(), 3);
        let order: Vec<usize> = ["# 身份", "# 性格与说话方式", "# 工作规则", "# 开始新对话时"]
            .iter()
            .map(|h| joined.find(h).unwrap())
            .collect();
        assert!(order.windows(2).all(|w| w[0] < w[1]));
        // An account's SOUL.md that overrides one section.
        let mine = assemble(&|name| (name == "SOUL.md").then(|| "## 说话风格\n- 每次十个字\n".to_string()));
        assert!(mine.contains("每次十个字"));
        assert!(mine.contains("## 红线"));
    }

    #[test]
    fn the_shipped_persona_names_no_outside_source_and_keeps_its_red_lines() {
        let joined = assemble(&|_| None);
        assert!(joined.contains("## 红线"));
        assert!(joined.contains("只通过决策区块下单"));
        assert!(slim(&joined, &SLIM_SECTIONS).contains("只通过决策区块下单"));
        let lower = joined.to_lowercase();
        for word in ["claude", "openai", "moonshot", "anthropic", "http://", "https://"] {
            assert!(!lower.contains(word), "{word}");
        }
    }

    #[test]
    fn agents_md_is_not_written_over_an_existing_claude_md() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("CLAUDE.md"), "player's own rules\n").unwrap();
        assert_eq!(write_agents_md(dir.path(), "persona v1").unwrap(), AgentsWrite::Written);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("CLAUDE.md")).unwrap(),
            "player's own rules\n"
        );
        assert!(std::fs::read_to_string(dir.path().join("AGENTS.md"))
            .unwrap()
            .starts_with(MARKER));
        assert_eq!(
            write_agents_md(dir.path(), "persona v1").unwrap(),
            AgentsWrite::Unchanged
        );
        assert_eq!(write_agents_md(dir.path(), "persona v2").unwrap(), AgentsWrite::Written);
        // An AGENTS.md the player wrote is left alone.
        let other = tempfile::tempdir().unwrap();
        std::fs::write(other.path().join("AGENTS.md"), "mine\n").unwrap();
        assert_eq!(
            write_agents_md(other.path(), "persona").unwrap(),
            AgentsWrite::PlayerOwned
        );
        assert_eq!(
            std::fs::read_to_string(other.path().join("AGENTS.md")).unwrap(),
            "mine\n"
        );
    }

    #[test]
    fn hashes_differ_when_the_text_differs() {
        assert_eq!(hash("a"), hash("a"));
        assert_ne!(hash("a"), hash("b"));
        assert_eq!(hash("").len(), 64);
    }

    /// The text of the fenced block under `## 决策区块规格` in the shipped working rules.
    fn spec_block() -> String {
        let agents = BASE_FILES.iter().find(|(n, _)| *n == "AGENTS.md").unwrap().1;
        let section = split_sections(agents)
            .into_iter()
            .find(|s| s.heading.as_deref() == Some("## 决策区块规格"))
            .expect("the shipped rules have the block's specification");
        let text = section.body;
        let start = text.find("<decision>").expect("an example block");
        let end = text.find("</decision>").expect("the end of the block") + "</decision>".len();
        let tail = text[end..]
            .lines()
            .find(|l| !l.trim().is_empty() && !l.starts_with("```"));
        format!("{}\n{}", &text[start..end], tail.unwrap_or_default())
    }

    #[test]
    fn the_shipped_specification_of_the_block_is_what_the_parser_reads() {
        use crate::chan::decision::{parse, Action, PriceSpec};
        let parsed = parse(&spec_block());
        let d = parsed.decision.expect("the example in the rules is a decision");
        assert_eq!(d.action, Action::Buy);
        assert_eq!(d.symbol.as_deref(), Some("600519"));
        assert_eq!((d.qty, d.price), (Some(200), Some(PriceSpec::Market)));
        assert_eq!(d.order_id, None, "an empty order_id is no order");
        assert_eq!((d.rule.as_deref(), d.confidence), (Some("R2"), Some(70)));
        assert!(parsed.say.contains("放量站上价值区上沿"));
        // The rules list the six action words the parser knows, and no stop or target.
        let spec = spec_block();
        assert!(
            spec.contains("# buy | sell | cancel | watch | unwatch | hold"),
            "{spec}"
        );
        for word in ["buy", "sell", "cancel", "watch", "unwatch", "hold"] {
            let block = format!(
                "<decision>\naction: {word}\nsymbol: 600519\nqty: 100\nprice: market\norder_id: 1\n</decision>"
            );
            assert_eq!(parse(&block).decision.map(|d| d.action.word()), Ok(word), "{word}");
        }
        for word in ["set_stop", "set_target", "stop:", "target:"] {
            assert!(!spec.contains(word), "{word}");
        }
    }

    #[test]
    fn the_shipped_files_name_no_stop_or_target_to_set() {
        let all = assemble(&|_| None);
        let skill = SKILL_FILES[0].1;
        for text in [all.as_str(), skill] {
            for word in ["set_stop", "set_target", "stop:", "target:", "建议停损", "系统建议止损"] {
                assert!(!text.contains(word), "{word}");
            }
        }
        // They say that a position is left by a sell of hers.
        assert!(all.contains("没有止损单") && skill.contains("没有止损单"));
    }

    #[test]
    fn the_shipped_files_keep_the_red_lines_in_one_place_and_name_no_outside_source() {
        let all = assemble(&|_| None);
        assert_eq!(all.matches("## 红线").count(), 1);
        assert_eq!(all.matches("## 决策区块规格").count(), 1);
        assert!(all.contains("## 我是谁"));
        let skill = SKILL_FILES[0].1;
        for text in [all.as_str(), skill] {
            for word in ["http", "www.", "论文", "《"] {
                assert!(!text.contains(word), "{word}");
            }
        }
        // The rules of the method are in the skill file.
        for rule in ["R1", "R2", "R3", "R4"] {
            assert!(skill.contains(rule), "{rule}");
        }
    }

    #[test]
    fn the_skill_files_are_written_under_the_marker_and_a_players_own_stay() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(write_skills(dir.path()).unwrap(), 1);
        let path = dir.path().join("skills").join("volume-profile").join("SKILL.md");
        assert!(std::fs::read_to_string(&path).unwrap().starts_with(MARKER));
        assert_eq!(write_skills(dir.path()).unwrap(), 0, "unchanged");
        std::fs::write(&path, "mine\n").unwrap();
        assert_eq!(write_skills(dir.path()).unwrap(), 0);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "mine\n");
    }

    #[test]
    fn the_shipped_rules_name_every_tool_and_keep_the_drawing_rules_in_a_section_of_their_own() {
        let agents = BASE_FILES.iter().find(|(name, _)| *name == "AGENTS.md").unwrap().1;
        let soul = BASE_FILES.iter().find(|(name, _)| *name == "SOUL.md").unwrap().1;
        let sections = split_sections(agents);
        let section = |heading: &str| {
            sections
                .iter()
                .find(|s| s.heading.as_deref() == Some(heading))
                .unwrap_or_else(|| panic!("{heading}"))
                .body
                .clone()
        };
        let tools = section("## 工具");
        for tool in crate::brain::acp::OUR_TOOLS {
            assert!(
                tools.contains(&format!("`{tool}`")),
                "{tool} is not in the tool section"
            );
        }
        assert!(!agents.contains("我只有查询用的工具"), "she has drawing tools too");
        assert!(tools.contains("不会下单"), "the drawing tools are said not to trade");
        let drawings = section("## 图形");
        for rule in ["玩家锁定", "玩家开口", "get_market", "根据什么"] {
            assert!(drawings.contains(rule), "{rule}");
        }
        assert!(
            !PROTECTED.contains(&"## 图形"),
            "the player may rewrite the drawing rules"
        );
        // The red lines are not where the drawing rules are.
        assert!(!soul.contains("图形") && !soul.contains("chart_object"));
    }

    #[test]
    fn an_account_that_rewrites_the_tools_keeps_the_drawing_rules_and_one_that_rewrites_them_replaces_them() {
        let agents = BASE_FILES.iter().find(|(name, _)| *name == "AGENTS.md").unwrap().1;
        let theirs_tools = "## 工具\n- 我自己的说法\n";
        let out = override_file(agents, theirs_tools);
        assert!(out.contains("我自己的说法"));
        assert!(!out.contains("`list_chart_objects`"));
        assert!(
            out.contains("## 图形\n- 我画的图形我自己管"),
            "the drawing rules stand apart from the tools"
        );
        let theirs_drawings = "## 图形\n- 一律不画\n";
        let out = override_file(agents, theirs_drawings);
        assert!(out.contains("## 图形\n- 一律不画\n"));
        assert!(!out.contains("我画的图形我自己管"));
        assert!(out.contains("`create_chart_object`"), "the tool list stays");
        // A base without the heading drops the account's section.
        let old_base = "# 标题\n\n## 工具\n- 查询\n";
        let out = override_file(old_base, theirs_drawings);
        assert!(!out.contains("一律不画") && !out.contains("## 图形"));
        // Through the whole assembly the red lines are the base's whatever the account writes.
        let joined = assemble(&|name| (name == "AGENTS.md").then(|| theirs_drawings.to_string()));
        assert!(joined.contains("一律不画") && joined.contains("## 红线"));
    }
}
