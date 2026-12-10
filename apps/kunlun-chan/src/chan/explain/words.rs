//! The words of her trade the player already knows, so that an explanation does not explain them
//! again.
//!
//! A small glossary lists the jargon she uses, each term with the other ways she and the player
//! write it. A term counts as known when it was said in [`TOLD_TIMES`] explanations that were
//! heard to the end, or when it stands in the player's own recent chat lines (a player who writes
//! "POC" knows it). Pure: the texts come from the caller.

/// The explanations a term must have been said in to count as known.
pub const TOLD_TIMES: usize = 2;

/// One term of her jargon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Term {
    /// How the prompt lists it, with the plain meaning where the term alone would not say it
    pub label: &'static str,
    /// The spellings that count as the term; matched without regard to case
    pub variants: &'static [&'static str],
}

/// The jargon she uses, in the order the prompt lists it.
pub const GLOSSARY: [Term; 14] = [
    Term {
        label: "POC（控制点）",
        variants: &["POC", "控制点"],
    },
    Term {
        label: "价值区",
        variants: &["价值区", "VAH", "VAL"],
    },
    Term {
        label: "横盘区间",
        variants: &["横盘区间", "横盘"],
    },
    Term {
        label: "挂单",
        variants: &["挂单"],
    },
    Term {
        label: "成本",
        variants: &["成本"],
    },
    Term {
        label: "developing（正在形成的那一段）",
        variants: &["developing", "正在形成"],
    },
    Term {
        label: "market profile（成交量分布图）",
        variants: &["market profile", "成交量分布"],
    },
    Term {
        label: "承接带",
        variants: &["承接"],
    },
    Term {
        label: "压力带",
        variants: &["压力带"],
    },
    Term {
        label: "突破关卡",
        variants: &["突破关卡", "关卡"],
    },
    Term {
        label: "放量",
        variants: &["放量", "缩量"],
    },
    Term {
        label: "回撤",
        variants: &["回撤"],
    },
    Term {
        label: "恢复因子",
        variants: &["恢复因子"],
    },
    Term {
        label: "接货",
        variants: &["接货"],
    },
];

impl Term {
    /// Whether `text` uses the term.
    pub fn is_in(&self, text: &str) -> bool {
        let lower = text.to_lowercase();
        self.variants.iter().any(|v| lower.contains(&v.to_lowercase()))
    }
}

/// The labels of the terms the player knows: those said in at least [`TOLD_TIMES`] of the `told`
/// texts (the sentences of one explanation heard to the end, joined, make one text) or found in any
/// of the player's own `lines`. In the glossary's order.
pub fn known(told: &[String], lines: &[String]) -> Vec<&'static str> {
    GLOSSARY
        .iter()
        .filter(|term| {
            lines.iter().any(|l| term.is_in(l)) || told.iter().filter(|t| term.is_in(t)).count() >= TOLD_TIMES
        })
        .map(|term| term.label)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn a_term_is_known_after_two_explanations_or_when_the_player_wrote_it() {
        assert!(known(&[], &[]).is_empty());
        let once = texts(&["今天的控制点在这里"]);
        assert!(known(&once, &[]).is_empty(), "one explanation is not enough");
        let twice = texts(&["今天的控制点在这里", "旧 POC 被压回来了，挂单要耐心"]);
        assert_eq!(known(&twice, &[]), ["POC（控制点）"], "a variant counts as the term");
        // Two mentions in one explanation are one explanation.
        assert!(known(&texts(&["价值区。价值区在上移"]), &[]).is_empty());
        // The player's own words count at once, in any case.
        let said = texts(&["我挂单在 24.5，poc 在哪"]);
        assert_eq!(known(&[], &said), ["POC（控制点）", "挂单"]);
    }

    #[test]
    fn the_known_terms_come_in_the_order_of_the_glossary() {
        let told = texts(&["恢复因子 回撤 成本", "成本 回撤 恢复因子"]);
        assert_eq!(known(&told, &[]), ["成本", "回撤", "恢复因子"]);
    }

    #[test]
    fn every_term_has_a_label_and_spellings_that_find_it() {
        for term in GLOSSARY {
            assert!(!term.label.is_empty() && !term.variants.is_empty());
            assert!(term.variants.iter().all(|v| term.is_in(v)), "{}", term.label);
        }
    }
}
