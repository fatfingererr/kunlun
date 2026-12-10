//! Which symbols a reply and the player's line before it talk about.
//!
//! A symbol is mentioned by its six-digit code, by its full name, or, when it is on the attention
//! list, by the first two characters of its name, provided that pair points to exactly one symbol of
//! the list. The answer is at most [`MAX`] symbols in the order they first appear. It is better to
//! find one too many than to miss one: a symbol she does not talk about costs a few lines of the
//! prompt, a symbol that is missing leaves her without its prices. Pure.

use std::collections::BTreeMap;

/// The most symbols an explanation prepares.
pub const MAX: usize = 5;
/// The length of a symbol's short name.
const SHORT: usize = 2;

/// A symbol and its name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Named {
    /// The six-digit code
    pub symbol: String,
    /// The full name
    pub name: String,
}

impl Named {
    /// A symbol with its name.
    pub fn new(symbol: &str, name: &str) -> Named {
        Named {
            symbol: symbol.to_string(),
            name: name.to_string(),
        }
    }
}

/// The symbols that may be named, and the names.
#[derive(Debug, Clone, Default)]
pub struct Vocabulary {
    /// Every symbol of the instrument book with its name; empty while the book is not loaded, when
    /// any six-digit code counts
    pub book: Vec<Named>,
    /// The attention list: the holdings, the watch list and the chart's symbol
    pub attention: Vec<Named>,
}

/// Where in a text a symbol is named.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    /// Byte offset of the first character of the mention
    pub at: usize,
    /// The symbol
    pub symbol: String,
}

/// The six-digit runs of digits in `text`, with their offsets.
fn codes(text: &str) -> Vec<(usize, &str)> {
    let mut found = Vec::new();
    let mut start: Option<usize> = None;
    for (i, c) in text.char_indices().chain(std::iter::once((text.len(), ' '))) {
        match (c.is_ascii_digit(), start) {
            (true, None) => start = Some(i),
            (false, Some(s)) => {
                if i - s == 6 {
                    found.push((s, &text[s..i]));
                }
                start = None;
            }
            _ => {}
        }
    }
    found
}

impl Vocabulary {
    fn knows(&self, code: &str) -> bool {
        self.book.is_empty() || self.book.iter().any(|n| n.symbol == code)
    }

    /// The first two characters of each name on the attention list that belong to one symbol only.
    fn short_names(&self) -> Vec<(String, &str)> {
        let mut owners: BTreeMap<String, Vec<&str>> = BTreeMap::new();
        for item in &self.attention {
            let short: String = item.name.chars().take(SHORT).collect();
            if short.chars().count() == SHORT {
                let symbols = owners.entry(short).or_default();
                if !symbols.contains(&item.symbol.as_str()) {
                    symbols.push(&item.symbol);
                }
            }
        }
        owners
            .into_iter()
            .filter_map(|(short, symbols)| match symbols[..] {
                [only] => Some((short, only)),
                _ => None,
            })
            .collect()
    }

    /// Every place `text` names a symbol, by offset; a symbol named twice appears twice, a name and
    /// its short form at one place once.
    pub fn hits(&self, text: &str) -> Vec<Hit> {
        let mut hits: Vec<Hit> = codes(text)
            .into_iter()
            .filter(|(_, code)| self.knows(code))
            .map(|(at, code)| Hit {
                at,
                symbol: code.to_string(),
            })
            .collect();
        let full = self
            .book
            .iter()
            .chain(&self.attention)
            .filter(|n| n.name.chars().count() >= SHORT);
        for item in full {
            hits.extend(text.match_indices(item.name.as_str()).map(|(at, _)| Hit {
                at,
                symbol: item.symbol.clone(),
            }));
        }
        for (short, symbol) in self.short_names() {
            hits.extend(text.match_indices(short.as_str()).map(|(at, _)| Hit {
                at,
                symbol: symbol.to_string(),
            }));
        }
        hits.sort_by(|a, b| a.at.cmp(&b.at).then_with(|| a.symbol.cmp(&b.symbol)));
        hits.dedup();
        hits
    }

    /// The symbols the `texts` name, at most [`MAX`], in the order they first appear; the texts are
    /// read one after the other.
    pub fn mentioned(&self, texts: &[&str]) -> Vec<String> {
        let joined = texts.join("\n");
        let mut found: Vec<String> = Vec::new();
        for hit in self.hits(&joined) {
            if !found.contains(&hit.symbol) {
                found.push(hit.symbol);
            }
        }
        found.truncate(MAX);
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vocabulary() -> Vocabulary {
        Vocabulary {
            book: vec![
                Named::new("600036", "招商银行"),
                Named::new("600887", "伊利股份"),
                Named::new("000651", "格力电器"),
                Named::new("600519", "贵州茅台"),
                Named::new("000001", "平安银行"),
                Named::new("000002", "平安证券"),
            ],
            attention: vec![
                Named::new("600036", "招商银行"),
                Named::new("600887", "伊利股份"),
                Named::new("000001", "平安银行"),
                Named::new("000002", "平安证券"),
            ],
        }
    }

    #[test]
    fn codes_names_and_short_names_are_found_in_the_order_they_appear() {
        let v = vocabulary();
        assert_eq!(
            v.mentioned(&["先看 600887，再看招商，最后是格力电器。"]),
            ["600887", "600036", "000651"]
        );
        assert_eq!(
            v.mentioned(&["伊利的成本，招商银行的成本，600887 又出现"]),
            ["600887", "600036"]
        );
    }

    #[test]
    fn a_short_name_counts_only_when_it_is_on_the_attention_list_and_means_one_symbol() {
        let v = vocabulary();
        assert!(
            v.mentioned(&["格力今天不错"]).is_empty(),
            "格力 is in the book but not on the list"
        );
        assert!(
            v.mentioned(&["平安今天不错"]).is_empty(),
            "two symbols of the list start with 平安"
        );
        assert_eq!(
            v.mentioned(&["平安银行今天不错"]),
            ["000001"],
            "the full name is enough"
        );
    }

    #[test]
    fn a_code_is_six_digits_alone_and_a_known_one_when_the_book_is_loaded() {
        let v = vocabulary();
        assert!(v.mentioned(&["成交 1234567 手，价格 24.50"]).is_empty());
        assert!(v.mentioned(&["代码 123456 不存在"]).is_empty());
        assert_eq!(v.mentioned(&["代码600519，"]), ["600519"]);
        let unloaded = Vocabulary::default();
        assert_eq!(
            unloaded.mentioned(&["代码 123456"]),
            ["123456"],
            "without a book any code counts"
        );
    }

    #[test]
    fn the_reply_and_the_players_line_are_read_in_turn_and_at_most_five_come_back() {
        let v = vocabulary();
        assert_eq!(v.mentioned(&["回覆里是伊利", "玩家说招商银行"]), ["600887", "600036"]);
        let many = "600036 600887 000651 600519 000001 000002";
        assert_eq!(v.mentioned(&[many]).len(), MAX);
        let hits = v.hits("招商银行 600036 招商");
        assert_eq!(
            hits.iter().map(|h| h.at).collect::<Vec<_>>(),
            [0, "招商银行 ".len(), "招商银行 600036 ".len()],
            "the name and its short form at one place count once"
        );
    }

    #[test]
    fn the_reply_of_a_model_session_names_its_three_symbols_in_the_order_it_takes_them() {
        let reply = include_str!("../../../tests/fixtures/explain/three_stocks.reply.txt");
        let player = include_str!("../../../tests/fixtures/explain/three_stocks.player.txt");
        let mut v = vocabulary();
        v.book.push(Named::new("000651", "格力电器"));
        assert_eq!(v.mentioned(&[reply, player]), ["600036", "600887", "000651"]);
    }
}
