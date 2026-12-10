//! What she says while she thinks: four or five characters about what she is thinking of, in the
//! block of the left column under her name.
//!
//! * [`Topic`], [`words`]: what she thinks about, as the program knows it (the tool she runs, the
//!   decision round, a reply in the chat on its way, a script being written), and the words for it.
//!   The whole table is [`TOOL_WORDS`], [`round_words`], [`CHAT_WORDS`], [`EXPLAIN_WORDS`] and
//!   [`FALLBACK_WORDS`].
//! * [`Speech`]: the words fading in and out and crossfading from some to others, pure with the
//!   clock as an argument; frames are asked for only while something fades.

use crate::chan::schedule::TurnKind;

/// Length of the fade of the words in and out, in seconds.
pub const FADE_S: f64 = 0.15;
/// Length of the crossfade from some words to others, in seconds.
pub const WORDS_FADE_S: f64 = 0.15;

/// The words for each tool of ours. `None` keeps the words on screen: the tool sets her
/// face, which is not what she thinks about.
pub const TOOL_WORDS: [(&str, Option<&str>); 17] = [
    ("search_instruments", Some("找商品")),
    ("get_market", Some("看行情")),
    ("get_volume_profile", Some("看量价分布")),
    ("get_signals", Some("看讯号")),
    ("get_account", Some("看持仓")),
    ("get_recent_activity", Some("看委托")),
    ("get_state", Some("想想状态")),
    ("get_journal", Some("翻翻日志")),
    ("memory_search", Some("回想一下")),
    ("memory_remember", Some("记下来")),
    ("express", None),
    ("list_chart_objects", Some("看看图形")),
    ("get_chart_object", Some("看这个图形")),
    ("create_chart_object", Some("画一下")),
    ("update_chart_object", Some("改一下")),
    ("delete_chart_object", Some("擦掉它")),
    ("chart_objects_batch", Some("画几笔")),
];
/// The words while a reply in the chat is on its way and no tool of ours runs.
pub const CHAT_WORDS: &str = "想想怎么说";
/// The words while the script of an explanation is being written.
pub const EXPLAIN_WORDS: &str = "想想怎么讲";
/// The words when nothing more is known.
pub const FALLBACK_WORDS: &str = "想一想";

/// The kinds of round, in the order of the day.
const ROUNDS: [TurnKind; 6] = [
    TurnKind::PreOpen,
    TurnKind::OpenCheck,
    TurnKind::Event,
    TurnKind::Routine,
    TurnKind::PreClose,
    TurnKind::Review,
];

/// The words of a decision round of `kind` while no tool of ours runs.
pub fn round_words(kind: TurnKind) -> &'static str {
    match kind {
        TurnKind::PreOpen => "盘前计划",
        TurnKind::OpenCheck => "看看开盘",
        TurnKind::Event => "有新动静",
        TurnKind::Routine => "例行巡盘",
        TurnKind::PreClose => "收盘前看",
        TurnKind::Review => "复盘中",
    }
}

/// Every word of the table once, in its order: the tools', the rounds', the chat's, the fallback.
pub fn all_words() -> Vec<&'static str> {
    let mut all: Vec<&'static str> = TOOL_WORDS.iter().filter_map(|(_, w)| *w).collect();
    all.extend(ROUNDS.iter().map(|k| round_words(*k)));
    all.extend([CHAT_WORDS, EXPLAIN_WORDS, FALLBACK_WORDS]);
    let mut seen = std::collections::BTreeSet::new();
    all.retain(|w| seen.insert(*w));
    all
}

/// The tool of ours that `name` names, however the agent spells it: `get_market`,
/// `kunlun get_market`, `mcp__kunlun__get_market`, `kunlun_get_market`, or a title that mentions
/// it. The last tool named wins.
pub fn our_tool(name: &str) -> Option<&'static str> {
    let lower = name.to_ascii_lowercase().replace("__", " ");
    lower
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .rev()
        .find_map(|token| {
            TOOL_WORDS
                .iter()
                .map(|(n, _)| *n)
                .find(|n| token == *n || token.strip_suffix(n).is_some_and(|head| head.ends_with('_')))
        })
}

/// What she thinks about, as the program knows it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Topic {
    /// The tool she runs, as the agent names it
    pub tool: Option<String>,
    /// The decision round that runs
    pub round: Option<TurnKind>,
    /// A reply in the chat is on its way
    pub chat: bool,
    /// The script of an explanation is being written
    pub explaining: bool,
}

/// The words for `topic`; `shown` is what is on screen now. The tool of ours she runs comes
/// first (one whose words are `None` keeps `shown`), then the script she writes, then the round,
/// then the chat, then the fallback. A tool that is not ours tells nothing.
pub fn words<'a>(topic: &Topic, shown: Option<&'a str>) -> &'a str {
    if let Some(tool) = topic.tool.as_deref().and_then(our_tool) {
        let entry = TOOL_WORDS.iter().find(|(n, _)| *n == tool).and_then(|(_, w)| *w);
        if let Some(w) = entry.or(shown) {
            return w;
        }
    }
    if topic.explaining {
        return EXPLAIN_WORDS;
    }
    match (topic.round, topic.chat) {
        (Some(kind), _) => round_words(kind),
        (None, true) => CHAT_WORDS,
        (None, false) => FALLBACK_WORDS,
    }
}

/// What to draw of her words now.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SpeechPlan {
    /// The opacity of the whole, 0 to 1; at 0 nothing is drawn
    pub alpha: f32,
    /// The words from the bottom up, each with its opacity: one, or two while they crossfade
    pub words: Vec<(String, f32)>,
    /// Something fades: draw again at once
    pub fading: bool,
}

impl SpeechPlan {
    /// Whether any words are drawn.
    pub fn visible(&self) -> bool {
        self.alpha > 0.0
    }
}

/// The fades of her words: in and out, and from some to the next.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Speech {
    /// Words are wanted on screen
    on: bool,
    /// When the last fade in or out began, and the opacity then
    since: f64,
    from: f32,
    /// The words on screen
    words: Option<String>,
    /// The words they replace while they crossfade, and when the crossfade began
    old: Option<String>,
    words_since: f64,
}

impl Speech {
    /// The opacity at `now`.
    fn alpha(&self, now: f64) -> f32 {
        let t = ((now - self.since) / FADE_S) as f32;
        if self.on {
            (self.from + t).clamp(0.0, 1.0)
        } else {
            (self.from - t).clamp(0.0, 1.0)
        }
    }

    /// How far the crossfade of the words has come at `now`, 1 when none runs.
    fn words_t(&self, now: f64) -> f32 {
        if self.old.is_none() {
            return 1.0;
        }
        (((now - self.words_since) / WORDS_FADE_S) as f32).clamp(0.0, 1.0)
    }

    /// The words on screen, also while they are on their way out.
    pub fn words(&self) -> Option<&str> {
        self.words.as_deref()
    }

    /// Shows `words` from `now`, or lets what is on screen go with `None`. Words that come back on
    /// their way out run the fade backwards from where it is.
    pub fn think(&mut self, words: Option<&str>, now: f64) {
        match words {
            Some(w) => {
                if !self.on {
                    self.turn(true, now);
                }
                self.set_words(w, now);
            }
            None if self.on => self.turn(false, now),
            None => {}
        }
    }

    fn turn(&mut self, on: bool, now: f64) {
        self.from = self.alpha(now);
        self.since = now;
        self.on = on;
    }

    /// Changes the words at `now`: they crossfade while some are on screen. Back to the words
    /// that were fading out, the crossfade runs backwards; another change during a crossfade keeps
    /// the more visible of the two underneath.
    fn set_words(&mut self, w: &str, now: f64) {
        if self.words.as_deref() == Some(w) {
            return;
        }
        let shown = self.words.take().filter(|_| self.alpha(now) > 0.0);
        match shown {
            None => self.old = None,
            Some(current) => {
                let t = self.words_t(now);
                match self.old.take() {
                    Some(old) if old == w && t < 1.0 => {
                        self.words_since = now - f64::from(1.0 - t) * WORDS_FADE_S;
                        self.old = Some(current);
                    }
                    Some(old) if t < 0.5 => {
                        self.words_since = now;
                        self.old = Some(old);
                    }
                    _ => {
                        self.words_since = now;
                        self.old = Some(current);
                    }
                }
            }
        }
        self.words = Some(w.to_string());
    }

    /// What to draw at `now`. Words that have faded out are forgotten.
    pub fn frame(&mut self, now: f64) -> SpeechPlan {
        let alpha = self.alpha(now);
        if !self.on && alpha <= 0.0 {
            self.words = None;
            self.old = None;
            return SpeechPlan::default();
        }
        let t = self.words_t(now);
        if t >= 1.0 {
            self.old = None;
        }
        let mut words = Vec::new();
        if let Some(old) = &self.old {
            words.push((old.clone(), 1.0 - t));
        }
        if let Some(w) = &self.words {
            words.push((w.clone(), t));
        }
        let fades = if self.on { alpha < 1.0 } else { alpha > 0.0 };
        SpeechPlan {
            alpha,
            words,
            fading: fades || self.old.is_some(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn topic(tool: Option<&str>, round: Option<TurnKind>, chat: bool) -> Topic {
        Topic {
            tool: tool.map(str::to_string),
            round,
            chat,
            explaining: false,
        }
    }

    #[test]
    fn the_words_name_the_tool_in_any_spelling_then_the_round_the_chat_or_nothing() {
        let table = [
            ("search_instruments", "找商品"),
            ("get_market", "看行情"),
            ("get_volume_profile", "看量价分布"),
            ("get_signals", "看讯号"),
            ("get_account", "看持仓"),
            ("get_recent_activity", "看委托"),
            ("get_state", "想想状态"),
            ("get_journal", "翻翻日志"),
            ("memory_search", "回想一下"),
            ("memory_remember", "记下来"),
        ];
        for (tool, want) in table {
            for spelled in [
                tool.to_string(),
                format!("kunlun {tool}"),
                format!("mcp__kunlun__{tool}"),
                format!("kunlun_{tool}"),
                format!("Kunlun/{}", tool.to_ascii_uppercase()),
                format!("{tool} (kunlun MCP server)"),
            ] {
                assert_eq!(words(&topic(Some(&spelled), None, false), None), want, "{spelled}");
                // The tool wins over the round and the chat, and over the words shown.
                assert_eq!(
                    words(&topic(Some(&spelled), Some(TurnKind::Routine), true), Some("想一想")),
                    want
                );
            }
        }
        // The face she makes keeps the words shown, else the round's, the chat's or the fallback.
        for spelled in ["express", "kunlun express", "mcp__kunlun__express"] {
            assert_eq!(
                words(&topic(Some(spelled), Some(TurnKind::Event), false), Some("看行情")),
                "看行情"
            );
            assert_eq!(
                words(&topic(Some(spelled), Some(TurnKind::Event), false), None),
                "有新动静"
            );
            assert_eq!(words(&topic(Some(spelled), None, true), None), "想想怎么说");
            assert_eq!(words(&topic(Some(spelled), None, false), None), "想一想");
        }
        // A round without a tool of ours: its words. A tool that is not ours tells nothing.
        for (kind, want) in [
            (TurnKind::PreOpen, "盘前计划"),
            (TurnKind::OpenCheck, "看看开盘"),
            (TurnKind::Event, "有新动静"),
            (TurnKind::Routine, "例行巡盘"),
            (TurnKind::PreClose, "收盘前看"),
            (TurnKind::Review, "复盘中"),
        ] {
            assert_eq!(words(&topic(None, Some(kind), false), None), want);
            assert_eq!(
                words(&topic(None, Some(kind), true), Some("看行情")),
                want,
                "over the chat"
            );
            assert_eq!(words(&topic(Some("Read file"), Some(kind), false), None), want);
        }
        // A script being written: its words over the round's and the chat's, under a tool's.
        let writing = |tool: Option<&str>| Topic {
            explaining: true,
            ..topic(tool, Some(TurnKind::Routine), true)
        };
        assert_eq!(words(&writing(None), None), "想想怎么讲");
        assert_eq!(words(&writing(Some("kunlun get_market")), None), "看行情");
        // A reply in the chat, and nothing known.
        assert_eq!(words(&topic(None, None, true), None), "想想怎么说");
        assert_eq!(words(&topic(Some("bash"), None, true), None), "想想怎么说");
        assert_eq!(words(&topic(None, None, false), None), "想一想");
        assert_eq!(words(&topic(Some("web_search"), None, false), Some("看行情")), "想一想");
        // Names that only look like ours are not.
        assert_eq!(our_tool("get_marketing"), None);
        assert_eq!(our_tool("forget_market"), None);
        assert_eq!(our_tool(""), None);
    }

    #[test]
    fn every_tool_of_ours_is_in_the_table_and_every_word_is_short_and_names_no_one() {
        for tool in crate::brain::acp::OUR_TOOLS {
            assert!(TOOL_WORDS.iter().any(|(n, _)| *n == tool), "{tool}");
        }
        assert_eq!(TOOL_WORDS.len(), crate::brain::acp::OUR_TOOLS.len());
        let all = all_words();
        assert_eq!(all.len(), 16 + 6 + 3);
        for w in all {
            let n = w.chars().count();
            assert!((3..=5).contains(&n), "{w}");
            assert!(!w.contains(crate::i18n::DEFAULT_NAME), "{w}");
        }
    }

    #[test]
    fn each_drawing_tool_has_words_of_its_own() {
        let topic = |tool: &str| Topic {
            tool: Some(tool.to_string()),
            ..Topic::default()
        };
        let expected = [
            ("list_chart_objects", "看看图形"),
            ("get_chart_object", "看这个图形"),
            ("create_chart_object", "画一下"),
            ("update_chart_object", "改一下"),
            ("delete_chart_object", "擦掉它"),
            ("chart_objects_batch", "画几笔"),
        ];
        let mut seen = std::collections::BTreeSet::new();
        for (tool, words_of_tool) in expected {
            assert_eq!(words(&topic(tool), None), words_of_tool, "{tool}");
            assert_eq!(words(&topic(&format!("kunlun {tool}")), None), words_of_tool, "{tool}");
            assert_eq!(
                words(&topic(&format!("mcp__kunlun__{tool}")), None),
                words_of_tool,
                "{tool}"
            );
            assert!(seen.insert(words_of_tool), "two tools share {words_of_tool}");
        }
        // A tool whose name only ends like one of these is not one of ours.
        assert_eq!(our_tool("my_create_chart_object"), Some("create_chart_object"));
        assert_eq!(our_tool("create_chart_objects"), None);
    }

    #[test]
    fn every_word_is_in_the_embedded_font() {
        use ab_glyph::{Font, FontRef};
        let definitions = kunlun_trading_app::fonts::definitions();
        let fonts: Vec<FontRef> = definitions
            .font_data
            .values()
            .map(|data| FontRef::try_from_slice(&data.font).expect("an embedded font parses"))
            .collect();
        for w in all_words() {
            for c in w.chars() {
                assert!(
                    fonts.iter().any(|f| f.glyph_id(c).0 != 0),
                    "{w}: {c:?} is in none of the embedded fonts"
                );
            }
        }
    }

    fn rounded(plan: &SpeechPlan) -> (f32, Vec<(String, f32)>) {
        let r = |v: f32| (v * 100.0).round() / 100.0;
        (
            r(plan.alpha),
            plan.words.iter().map(|(w, a)| (w.clone(), r(*a))).collect(),
        )
    }

    #[test]
    fn the_words_fade_in_hold_and_fade_out_and_ask_for_frames_only_while_they_fade() {
        let mut b = Speech::default();
        assert_eq!(b.frame(0.0), SpeechPlan::default());
        assert!(!b.frame(0.0).visible());
        b.think(Some("看行情"), 1.0);
        let start = b.frame(1.0);
        assert!(start.fading && !start.visible());
        let mid = b.frame(1.075);
        assert_eq!(rounded(&mid), (0.5, vec![("看行情".to_string(), 1.0)]));
        assert!(mid.fading);
        let held = b.frame(1.151);
        assert_eq!(rounded(&held), (1.0, vec![("看行情".to_string(), 1.0)]));
        assert!(!held.fading, "words that hold ask for no frame");
        // The same words again change nothing.
        b.think(Some("看行情"), 3.0);
        assert!(!b.frame(3.0).fading);
        // The thinking ends: the words fade out, then are forgotten.
        b.think(None, 4.0);
        let out = b.frame(4.075);
        assert_eq!(rounded(&out), (0.5, vec![("看行情".to_string(), 1.0)]));
        assert!(out.fading);
        assert_eq!(b.words(), Some("看行情"));
        assert_eq!(b.frame(4.151), SpeechPlan::default());
        assert_eq!(b.words(), None, "what is gone is forgotten");
        // A turn back on the way out runs the fade backwards from where it is.
        b.think(Some("想一想"), 5.0);
        b.frame(5.2);
        b.think(None, 6.0);
        b.think(Some("想一想"), 6.05);
        assert_eq!(rounded(&b.frame(6.05)).0, 0.67);
        assert_eq!(rounded(&b.frame(6.1)).0, 1.0);
    }

    #[test]
    fn new_words_crossfade_and_a_turn_back_runs_the_crossfade_backwards() {
        let mut b = Speech::default();
        b.think(Some("例行巡盘"), 0.0);
        b.frame(1.0);
        b.think(Some("看量价分布"), 2.0);
        let mid = b.frame(2.075);
        assert_eq!(
            rounded(&mid),
            (
                1.0,
                vec![("例行巡盘".to_string(), 0.5), ("看量价分布".to_string(), 0.5)]
            )
        );
        assert!(mid.fading, "the crossfade draws on");
        assert_eq!(rounded(&b.frame(2.151)), (1.0, vec![("看量价分布".to_string(), 1.0)]));
        assert!(!b.frame(2.2).fading);
        // Back to the round's words a third of the way in: from where it is, backwards.
        b.think(Some("看行情"), 3.0);
        b.think(Some("看量价分布"), 3.05);
        assert_eq!(
            rounded(&b.frame(3.05)),
            (
                1.0,
                vec![("看行情".to_string(), 0.33), ("看量价分布".to_string(), 0.67)]
            )
        );
        assert_eq!(rounded(&b.frame(3.11)), (1.0, vec![("看量价分布".to_string(), 1.0)]));
        // Words that change while they fade in from nothing do not crossfade.
        let mut b = Speech::default();
        b.think(Some("想想怎么说"), 0.0);
        b.think(Some("看持仓"), 0.0);
        assert_eq!(rounded(&b.frame(0.15)), (1.0, vec![("看持仓".to_string(), 1.0)]));
        // A change during a crossfade keeps the more visible words underneath.
        b.think(Some("看委托"), 1.0);
        b.think(Some("找商品"), 1.03);
        assert_eq!(
            rounded(&b.frame(1.03)).1,
            vec![("看持仓".to_string(), 1.0), ("找商品".to_string(), 0.0)]
        );
    }
}
