//! The tables a tab exports (`导出`, [`crate::ui::export`]): what the tab shows, as one sheet of
//! text cells ([`Sheet`]), drawn into an image ([`super::table_image`]) that is copied, saved as a
//! PNG or put on the pages of a PDF ([`super::pdf`]).
//!
//! A sheet has a title (the tab's name), a line under it (the account and when it was exported),
//! the notes the tab shows above its table (why a query failed, the orders' filters, or the tab's
//! text when it has nothing to list), and its tables ([`Section`]): the columns the tab shows, with
//! their headers, and the rows as the tab draws them, colours included, buttons left out. It is
//! drawn in the window's colours, dark or light ([`Palette`]).
//!
//! Exports are saved in `exports/` next to the executable, created when missing, as
//! `<tab>_<account>_<YYYYMMDD>_<HHMMSS>.png` or `.pdf` ([`file_stem`]): the tab (`orders`,
//! `positions`, `plan`, `funds`), the account logged in, and the time the status bar clock showed
//! (UTC+8); another export of the same second gets `_2`, and an existing file is never overwritten
//! ([`super::screenshot::save_new`]).

use super::screenshot;

/// Directory next to the executable the exports are saved in.
pub const DIR: &str = "exports";

/// A colour as red, green and blue.
pub type Rgb = [u8; 3];

/// Where a cell's text sits in its column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

/// One cell of a table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XCell {
    pub text: String,
    /// `None` for the text colour
    pub color: Option<Rgb>,
    pub align: Align,
    /// In the monospace font (numbers and codes), as the tab draws it
    pub mono: bool,
}

impl XCell {
    /// A text at the left of its column.
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            color: None,
            align: Align::Left,
            mono: false,
        }
    }

    /// A number: monospace, right-aligned.
    pub fn number(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            color: None,
            align: Align::Right,
            mono: true,
        }
    }

    pub fn color(self, color: Option<Rgb>) -> Self {
        Self { color, ..self }
    }

    pub fn align(self, align: Align) -> Self {
        Self { align, ..self }
    }

    pub fn mono(self) -> Self {
        Self { mono: true, ..self }
    }
}

/// One table of a sheet.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Section {
    /// Titles over groups of columns, one cell per column (most empty), drawn in a row above the
    /// headers from the left of their column; empty for no such row (the plan's `风控` and `目标`)
    pub groups: Vec<XCell>,
    /// The columns drawn on a tinted background, by index (the plan's risk columns); empty for none
    pub tinted: Vec<bool>,
    /// The headers, centred in their columns
    pub headers: Vec<String>,
    /// The rows, as many cells as headers each
    pub rows: Vec<Vec<XCell>>,
}

impl Section {
    /// A table of `headers` and `rows`.
    pub fn new(headers: Vec<String>, rows: Vec<Vec<XCell>>) -> Self {
        Self {
            groups: Vec::new(),
            tinted: Vec::new(),
            headers,
            rows,
        }
    }

    /// Whether column `i` is tinted.
    pub fn is_tinted(&self, i: usize) -> bool {
        self.tinted.get(i).copied().unwrap_or(false)
    }
}

/// A line above the tables.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub text: String,
    /// `None` for the hint colour
    pub color: Option<Rgb>,
}

/// The colours a sheet is drawn in: those of the window it is exported from, dark or light
/// ([`crate::ui::export::palette_of`]); [`Palette::LIGHT`] by default.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    /// The background, around and under the tables
    pub background: Rgb,
    /// A cell's text without a colour of its own
    pub text: Rgb,
    /// The title, the headers and a group title without a colour of its own (the window's bold text)
    pub strong: Rgb,
    /// The line under the title and a note without a colour of its own
    pub hint: Rgb,
    /// The band under the headers
    pub header_bg: Rgb,
    /// Every second row
    pub stripe: Rgb,
    /// The tint of the tinted columns, laid over them with `tint_alpha` of 255
    pub tint: Rgb,
    pub tint_alpha: u8,
}

impl Palette {
    /// Dark text on white.
    pub const LIGHT: Palette = Palette {
        background: [255, 255, 255],
        text: [33, 33, 33],
        strong: [33, 33, 33],
        hint: [120, 120, 120],
        header_bg: [234, 237, 241],
        stripe: [246, 247, 249],
        tint: [220, 70, 60],
        tint_alpha: 20,
    };
}

impl Default for Palette {
    fn default() -> Self {
        Palette::LIGHT
    }
}

/// What a tab exports.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sheet {
    /// The tab's name
    pub title: String,
    /// The account and when it was exported
    pub subtitle: String,
    pub notes: Vec<Note>,
    pub sections: Vec<Section>,
    /// The colours it is drawn in
    pub palette: Palette,
}

impl Sheet {
    /// The number of rows of every table.
    pub fn row_count(&self) -> usize {
        self.sections.iter().map(|s| s.rows.len()).sum()
    }
}

/// What becomes of an export.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportAction {
    /// A PNG put on the clipboard
    CopyPng,
    /// Saved as a PNG file
    SavePng,
    /// Saved as a PDF file
    SavePdf,
}

impl ExportAction {
    /// Name in the system log.
    pub fn tag(self) -> &'static str {
        match self {
            ExportAction::CopyPng => "copy_png",
            ExportAction::SavePng => "save_png",
            ExportAction::SavePdf => "save_pdf",
        }
    }

    /// The extension of the file it saves.
    pub fn ext(self) -> &'static str {
        match self {
            ExportAction::CopyPng | ExportAction::SavePng => "png",
            ExportAction::SavePdf => "pdf",
        }
    }
}

/// `<tab>_<account>_<YYYYMMDD>_<HHMMSS>` at UTC+8: the name of an export of `tab` (`orders`, …)
/// made at `us` while `account` is logged in, without the extension; `<tab>_<YYYYMMDD>_<HHMMSS>`
/// without an account. A character a file name should not hold becomes `_`.
pub fn file_stem(tab: &str, account: Option<&str>, us: u64) -> String {
    let name = match account.map(str::trim).filter(|a| !a.is_empty()) {
        Some(account) => format!("{tab}_{account}"),
        None => tab.to_string(),
    };
    screenshot::file_stem(Some(&name), us)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-11-17 06:30:25.5 UTC, 14:30:25 at UTC+8
    const TS: u64 = 1_794_897_025_500_000;

    #[test]
    fn an_export_is_named_after_the_tab_the_account_and_the_clock() {
        assert_eq!(
            file_stem("positions", Some("A0010000001"), TS),
            "positions_A0010000001_20261117_143025"
        );
        assert_eq!(file_stem("orders", None, TS), "orders_20261117_143025");
        assert_eq!(file_stem("plan", Some("  "), TS), "plan_20261117_143025");
        assert_eq!(
            file_stem("funds", Some("a/b"), TS),
            "funds_a_b_20261117_143025",
            "no directory separator"
        );
        assert_eq!(
            (
                ExportAction::CopyPng.ext(),
                ExportAction::SavePng.ext(),
                ExportAction::SavePdf.ext()
            ),
            ("png", "png", "pdf")
        );
        assert_eq!(ExportAction::SavePdf.tag(), "save_pdf");
    }

    #[test]
    fn cells_and_sections_say_how_they_are_drawn() {
        assert_eq!(
            XCell::number("1,200.00"),
            XCell {
                text: "1,200.00".into(),
                color: None,
                align: Align::Right,
                mono: true
            }
        );
        let side = XCell::text("买入").align(Align::Center).color(Some([200, 30, 30]));
        assert_eq!(
            (side.align, side.color, side.mono),
            (Align::Center, Some([200, 30, 30]), false)
        );
        assert!(XCell::text("600519").mono().mono);
        let mut s = Section::new(
            vec!["a".into(), "b".into()],
            vec![vec![XCell::text("x"), XCell::text("y")]],
        );
        s.tinted = vec![false, true];
        assert!(!s.is_tinted(0) && s.is_tinted(1) && !s.is_tinted(5));
        let sheet = Sheet {
            sections: vec![s.clone(), s],
            ..Sheet::default()
        };
        assert_eq!(sheet.row_count(), 2);
    }
}
