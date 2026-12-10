//! Marks a host asks the position table to show next to a row's symbol: a glyph in a colour with a
//! hover text.
//!
//! The marks are empty unless a host fills them, and empty marks leave the table exactly as it is
//! drawn without them.

use std::collections::BTreeMap;

/// One mark: the glyph, its colour and the text it shows on hover.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowMark {
    /// The text of the mark, one character
    pub glyph: &'static str,
    /// The glyph's colour
    pub rgb: [u8; 3],
    /// The text shown on hover
    pub hover: String,
}

/// The marks of the position rows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RowMarks {
    symbols: BTreeMap<String, RowMark>,
}

impl RowMarks {
    /// Replaces the marks with those of `symbols`.
    pub fn set(&mut self, symbols: BTreeMap<String, RowMark>) {
        self.symbols = symbols;
    }

    /// Whether there is no mark at all.
    pub fn is_empty(&self) -> bool {
        self.symbols.is_empty()
    }

    /// The mark of the position in `symbol`.
    pub fn symbol(&self, symbol: &str) -> Option<&RowMark> {
        self.symbols.get(symbol)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mark(glyph: &'static str, hover: &str) -> RowMark {
        RowMark {
            glyph,
            rgb: [1, 2, 3],
            hover: hover.into(),
        }
    }

    #[test]
    fn new_marks_are_empty_and_find_nothing() {
        let marks = RowMarks::default();
        assert!(marks.is_empty());
        assert!(marks.symbol("600519").is_none());
    }

    #[test]
    fn a_mark_is_looked_up_by_its_symbol() {
        let mut marks = RowMarks::default();
        marks.set(BTreeMap::from([("600519".to_string(), mark("b", "symbol"))]));
        assert!(!marks.is_empty());
        assert_eq!(marks.symbol("600519").map(|m| m.glyph), Some("b"));
        assert!(marks.symbol("000001").is_none());
        marks.set(BTreeMap::new());
        assert!(marks.is_empty());
    }
}
