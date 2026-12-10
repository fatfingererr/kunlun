//! The window of the instrument finder ([`crate::model::instrument_finder`]): the groups of industries
//! at the left, each with how many instruments it has and the picked one opened, the text and the
//! board to search with at the top, and the instruments that fit. A click on one puts its code into the new order form and closes the
//! window, and so does Enter for the first one; Escape closes it.

use egui::{
    Align2, Color32, ComboBox, Context, FontId, Id, Key, Modifiers, Pos2, Rect, RichText, ScrollArea, Sense, TextEdit,
    Ui, Vec2,
};
use kunlun_client::{Board, Describe, InstrumentItem, Lang};

use super::order_form::badges;
use crate::app::TradingApp;
use crate::i18n::Texts;
use crate::model::instrument_finder::{levels, Found, IndustryPick, InstrumentFinder};
use crate::theme;

/// The size of the window's inside.
const SIZE: [f32; 2] = [660.0, 440.0];
/// Width of the list of the industries.
const INDUSTRIES_WIDTH: f32 = 170.0;
/// How far the industries of a group stand in from it.
const INDENT: f32 = 14.0;
/// Height of a row of the instruments.
const ROW_HEIGHT: f32 = 20.0;
/// Where the columns of the instruments begin: the code, the name, the industry, the board and the
/// warnings.
const COLUMNS: [f32; 5] = [6.0, 66.0, 166.0, 290.0, 366.0];

/// Draws the window while it is open and does what is picked in it.
pub fn window(app: &mut TradingApp, ctx: &Context) {
    if !app.finder.open {
        return;
    }
    let (t, lang) = (app.t(), app.lang);
    let found = app.finder.find(&app.instruments);
    let mut asked = app.finder.clone();
    asked.opened = false;
    let mut open = true;
    let mut picked = None;
    egui::Window::new(t.find_title)
        .id(Id::new("instrument_finder"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .fixed_size(SIZE)
        .show(ctx, |ui| {
            ui.set_min_size(Vec2::from(SIZE));
            picked = body(ui, (t, lang), &found, &mut asked, app.finder.opened);
        });
    let escape = ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
    asked.open = open && picked.is_none() && !escape;
    app.finder = asked;
    if let Some(code) = picked {
        app.pick_symbol(code);
    }
}

/// The window's inside; the code that was picked comes back.
fn body(
    ui: &mut Ui,
    (t, lang): (&Texts, Lang),
    found: &Found<'_>,
    asked: &mut InstrumentFinder,
    opened: bool,
) -> Option<String> {
    let mut picked = None;
    ui.horizontal(|ui| {
        let edit = ui.add(
            TextEdit::singleline(&mut asked.query)
                .hint_text(t.find_text_hint)
                .desired_width(220.0),
        );
        if opened {
            edit.request_focus();
        }
        if edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
            picked = found.rows.first().map(|r| r.symbol.clone());
        }
        let shown = asked.board.map_or(t.find_all_boards, |b| b.describe(lang));
        ComboBox::from_id_salt("find_board")
            .selected_text(shown)
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut asked.board, None, t.find_all_boards);
                for board in Board::ALL {
                    ui.selectable_value(&mut asked.board, Some(board), board.describe(lang));
                }
            });
        let count = t.find_count.replace("{n}", &found.rows.len().to_string());
        ui.label(RichText::new(count).color(theme::HINT));
    });
    ui.separator();
    let height = ui.available_height();
    ui.horizontal_top(|ui| {
        ui.vertical(|ui| {
            ui.set_width(INDUSTRIES_WIDTH);
            ScrollArea::vertical()
                .id_salt("find_industries")
                .auto_shrink([false, false])
                .max_height(height)
                .show(ui, |ui| industries(ui, t, found, &mut asked.industry));
        });
        ui.separator();
        ui.vertical(|ui| {
            header(ui, t);
            if found.rows.is_empty() {
                ui.label(RichText::new(t.find_none).color(theme::HINT));
                return;
            }
            ScrollArea::vertical()
                .id_salt("find_rows")
                .auto_shrink([false, false])
                .show_rows(ui, ROW_HEIGHT, found.rows.len(), |ui, range| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    for item in &found.rows[range] {
                        if row(ui, (t, lang), item) {
                            picked = Some(item.symbol.clone());
                        }
                    }
                });
        });
    });
    picked
}

/// The list of the industries, every one at its head; a hint in its place while the master names none.
fn industries(ui: &mut Ui, t: &Texts, found: &Found<'_>, pick: &mut Option<IndustryPick>) {
    let all = format!("{} ({})", t.find_all_industries, found.total);
    if ui.selectable_label(pick.is_none(), all).clicked() {
        *pick = None;
    }
    if !found.classified {
        ui.add_space(4.0);
        ui.label(RichText::new(t.find_no_industries).small().color(theme::HINT));
        return;
    }
    for (industry, count) in &found.industries {
        let (name, indent) = match industry {
            IndustryPick::Group(name) => (name.as_str(), 0.0),
            IndustryPick::One(name) => (levels(name).1, INDENT),
            IndustryPick::Without => (t.find_without_industry, 0.0),
        };
        ui.horizontal(|ui| {
            ui.add_space(indent);
            let chosen = pick.as_ref() == Some(industry);
            if ui.selectable_label(chosen, format!("{name} ({count})")).clicked() {
                *pick = Some(industry.clone());
            }
        });
    }
}

/// Writes `text` into the column `n` of the row `rect`, cut where the next column begins.
fn cell(ui: &Ui, rect: Rect, n: usize, text: &str, color: Color32) {
    let left = rect.left() + COLUMNS[n];
    let right = COLUMNS.get(n + 1).map_or(rect.right(), |x| rect.left() + x - 4.0);
    let room = Rect::from_min_max(Pos2::new(left, rect.top()), Pos2::new(right, rect.bottom()));
    let font = if n == 0 {
        FontId::monospace(13.0)
    } else {
        FontId::proportional(13.0)
    };
    ui.painter().with_clip_rect(room.intersect(ui.clip_rect())).text(
        room.left_center(),
        Align2::LEFT_CENTER,
        text,
        font,
        color,
    );
}

/// The names of the columns.
fn header(ui: &mut Ui, t: &Texts) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), ROW_HEIGHT), Sense::hover());
    for (n, name) in [t.pos_col_symbol, t.find_col_name, t.find_col_industry, t.find_col_board]
        .into_iter()
        .enumerate()
    {
        cell(ui, rect, n, name, theme::HINT);
    }
}

/// One instrument; whether it was clicked.
fn row(ui: &mut Ui, (t, lang): (&Texts, Lang), item: &InstrumentItem) -> bool {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(ui.available_width(), ROW_HEIGHT), Sense::CLICK);
    if response.hovered() {
        let fill = ui.visuals().widgets.hovered.bg_fill;
        ui.painter().rect_filled(rect, 2.0, fill);
    }
    let ink = ui.visuals().text_color();
    cell(ui, rect, 0, &item.symbol, ink);
    cell(ui, rect, 1, &item.name, ink);
    cell(
        ui,
        rect,
        2,
        item.industry.as_deref().map_or("—", |i| levels(i).1),
        theme::HINT,
    );
    cell(ui, rect, 3, item.board().map_or("", |b| b.describe(lang)), theme::HINT);
    let warnings: Vec<&str> = badges(t, lang, item)
        .iter()
        .filter(|b| b.warns)
        .map(|b| b.text)
        .collect();
    cell(ui, rect, 4, &warnings.join(" "), theme::WARN);
    response.clicked()
}
