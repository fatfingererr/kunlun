//! Lines a host asks the trading App's chart to draw besides its own: a price, a label and a
//! colour for a symbol, solid or dashed.
//!
//! The layer is empty unless a host fills it, and an empty layer leaves the chart exactly as it
//! is drawn without one. The lines have no effect on the chart's price range.

use kunlun_client::Price;

/// One line on the chart of `symbol`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtraLine {
    /// The symbol whose chart shows the line
    pub symbol: String,
    /// Where the line lies
    pub price: Price,
    /// The text in the box at the line's left end
    pub label: String,
    /// The colour of the line and its box
    pub rgb: [u8; 3],
    /// Whether the line is dashed
    pub dashed: bool,
}

/// The lines a host asks the chart to draw.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExtraLayer {
    lines: Vec<ExtraLine>,
}

impl ExtraLayer {
    /// Replaces the lines with `lines`.
    pub fn set(&mut self, lines: Vec<ExtraLine>) {
        self.lines = lines;
    }

    /// Whether there is no line at all.
    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    /// The lines of `symbol`, in the order they were set.
    pub fn of<'a>(&'a self, symbol: &'a str) -> impl Iterator<Item = &'a ExtraLine> + 'a {
        self.lines.iter().filter(move |l| l.symbol == symbol)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(symbol: &str, units: i64, label: &str) -> ExtraLine {
        ExtraLine {
            symbol: symbol.into(),
            price: Price::new(units * 100, 2).expect("a price"),
            label: label.into(),
            rgb: [217, 68, 58],
            dashed: true,
        }
    }

    #[test]
    fn a_new_layer_is_empty() {
        let layer = ExtraLayer::default();
        assert!(layer.is_empty());
        assert_eq!(layer.of("600519").count(), 0);
    }

    #[test]
    fn the_lines_of_a_symbol_come_back_in_the_order_they_were_set() {
        let mut layer = ExtraLayer::default();
        layer.set(vec![
            line("600519", 1505, "a"),
            line("000001", 11, "b"),
            line("600519", 1560, "c"),
        ]);
        assert!(!layer.is_empty());
        let labels: Vec<&str> = layer.of("600519").map(|l| l.label.as_str()).collect();
        assert_eq!(labels, ["a", "c"]);
        assert_eq!(layer.of("000001").count(), 1);
        assert_eq!(layer.of("300750").count(), 0);
    }

    #[test]
    fn setting_replaces_and_an_empty_set_clears() {
        let mut layer = ExtraLayer::default();
        layer.set(vec![line("600519", 1505, "a")]);
        layer.set(vec![line("000001", 11, "b")]);
        assert_eq!(layer.of("600519").count(), 0);
        assert_eq!(layer.of("000001").count(), 1);
        layer.set(Vec::new());
        assert!(layer.is_empty());
    }
}
