//! The watch strip above the chart: the watch list and the holdings it does not name, one entry
//! per symbol as `招商银行 44.95 ▲ +2.34%` with three spaces between two entries, and the plus
//! button at the right end.
//!
//! When the entries do not fit they scroll to the left like a ticker and come round again; the
//! strip stands still while the pointer is on it (so an entry can be clicked) and when the
//! `marquee` setting is off. Clicking an entry points the chart at its symbol, a right click
//! removes it from the watch list or puts a held one on it, and hovering shows its code.

use egui::{Align, Color32, FontId, Galley, Key, Layout, Rect, RichText, Sense, Ui, Vec2};
use kunlun_client::{Market, Price};
use kunlun_trading_app::model::timefmt::now_us;
use kunlun_trading_app::theme;
use std::sync::Arc;

use crate::app::ChanApp;
use crate::chan::messages::{price_text, Message, Speaker};
use crate::chan::watchlist::{AddedBy, AttentionItem, AttentionReason, WatchError};
use crate::i18n::ZH;
use crate::ui::marquee::{Scroller, FRAME};

/// What the strip keeps between frames: where the text stands and the entry a right click was on.
#[derive(Debug, Clone, Default)]
pub struct TickerState {
    scroll: Scroller,
    menu: Option<String>,
}

/// What stands between two entries.
pub const SEPARATOR: &str = "   ";
/// Size of the entries' text.
const FONT_SIZE: f32 = 14.0;
/// Suggestions the add field lists at most.
const SUGGESTIONS: usize = 8;

/// A price as a number, for a percentage that is shown and nothing else.
fn as_f64(p: Price) -> f64 {
    p.mantissa as f64 / 10f64.powi(i32::from(p.scale))
}

/// The change of `close` against `prev`, in percent; `None` without a previous close above zero.
pub fn change_pct(close: Price, prev: Option<Price>) -> Option<f64> {
    let prev = as_f64(prev?);
    (prev > 0.0).then(|| (as_f64(close) - prev) / prev * 100.0)
}

/// One symbol of the strip.
#[derive(Debug, Clone, PartialEq)]
pub struct TickItem {
    /// The code
    pub symbol: String,
    /// The short name
    pub name: Option<String>,
    /// The latest price
    pub last: Option<Price>,
    /// The change against the previous close, in percent
    pub pct: Option<f64>,
}

/// Which way a change goes, as it is shown: up and down from half a hundredth of a percent on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trend {
    Up,
    Down,
    Flat,
}

/// The way `pct` goes.
pub fn trend(pct: Option<f64>) -> Trend {
    match pct {
        Some(p) if p >= 0.005 => Trend::Up,
        Some(p) if p <= -0.005 => Trend::Down,
        _ => Trend::Flat,
    }
}

/// The words of an entry: the name (the code while the name is not known), the price, an arrow
/// and the change with two decimals: `招商银行 44.95 ▲ +2.34%`, `平安银行 11.31 ▼ -0.80%`,
/// `万科A 8.00 0.00%`.
pub fn item_text(item: &TickItem) -> String {
    let mut text = item.name.clone().unwrap_or_else(|| item.symbol.clone());
    if let Some(last) = item.last {
        text.push(' ');
        text.push_str(&price_text(last));
    }
    if let Some(pct) = item.pct {
        match trend(Some(pct)) {
            Trend::Up => text.push_str(&format!(" ▲ +{:.2}%", pct.abs())),
            Trend::Down => text.push_str(&format!(" ▼ -{:.2}%", pct.abs())),
            Trend::Flat => text.push_str(" 0.00%"),
        }
    }
    text
}

/// The colour of an entry: red up, green down, the text colour flat.
fn colour(item: &TickItem, text: Color32) -> Color32 {
    match trend(item.pct) {
        Trend::Up => theme::PRICE_UP,
        Trend::Down => theme::PRICE_DOWN,
        Trend::Flat => text,
    }
}

/// The entry under `x` (relative to where the first copy of the entries starts) for entries
/// `widths` wide with `sep` between them, the whole repeating every `cycle` points when it scrolls
/// (`None`: drawn once). `None` between two entries and past the last.
pub fn item_at(widths: &[f32], sep: f32, cycle: Option<f32>, x: f32) -> Option<usize> {
    let x = match cycle {
        Some(c) if c > 0.0 => x.rem_euclid(c),
        _ => x,
    };
    let mut left = 0.0;
    for (i, w) in widths.iter().enumerate() {
        if x >= left && x < left + w {
            return Some(i);
        }
        left += w + sep;
    }
    None
}

/// The entries of the watch list and the holdings with the prices the trading App has.
fn items(app: &ChanApp, list: &[AttentionItem]) -> Vec<TickItem> {
    list.iter()
        .map(|a| {
            let live = app.trading.live.get(Market::CnA, &a.symbol);
            let held_prev = app
                .chan
                .view
                .as_ref()
                .and_then(|v| v.holding(&a.symbol))
                .and_then(|h| h.prev_close);
            TickItem {
                symbol: a.symbol.clone(),
                name: app.trading.instruments.name(&a.symbol).map(str::to_string),
                last: live.map(|l| l.close),
                pct: live.and_then(|l| change_pct(l.close, l.prev_close.or(held_prev))),
            }
        })
        .collect()
}

/// Draws the strip.
pub fn show(app: &mut ChanApp, ui: &mut Ui) {
    let list = app.chan.attention();
    let entries = items(app, &list);
    let mut pick: Option<String> = None;
    let mut remove: Option<String> = None;
    let mut add: Option<String> = None;
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        add_button(app, ui, &mut add);
        let room = ui.available_width();
        if entries.is_empty() {
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.label(RichText::new(ZH.watch_empty).color(theme::HINT));
            });
            return;
        }
        ticker(app, ui, room, &list, &entries, &mut pick, &mut remove, &mut add);
    });
    if let Some(symbol) = pick {
        app.trading.order_form.symbol = symbol;
    }
    if let Some(symbol) = remove {
        remove_symbol(app, &symbol);
    }
    if let Some(symbol) = add {
        add_symbol(app, &symbol);
    }
}

/// The scrolling entries in a room `room` wide.
#[allow(clippy::too_many_arguments)]
fn ticker(
    app: &mut ChanApp,
    ui: &mut Ui,
    room: f32,
    list: &[AttentionItem],
    entries: &[TickItem],
    pick: &mut Option<String>,
    remove: &mut Option<String>,
    add: &mut Option<String>,
) {
    let font = FontId::proportional(FONT_SIZE);
    let text_colour = ui.visuals().text_color();
    let selected = app.trading.order_form.symbol.trim().to_string();
    let galleys: Vec<Arc<Galley>> = entries
        .iter()
        .map(|e| {
            ui.painter()
                .layout_no_wrap(item_text(e), font.clone(), colour(e, text_colour))
        })
        .collect();
    let sep = ui
        .painter()
        .layout_no_wrap(SEPARATOR.to_string(), font.clone(), text_colour)
        .size()
        .x;
    let widths: Vec<f32> = galleys.iter().map(|g| g.size().x).collect();
    let total = widths.iter().sum::<f32>() + sep * widths.len().saturating_sub(1) as f32;
    let height = ui.spacing().interact_size.y.max(FONT_SIZE + 6.0);
    let (rect, response) = ui.allocate_exact_size(Vec2::new(room, height), Sense::click());
    let scrolls = app.chan.config.marquee && total > rect.width();
    let cycle = scrolls.then_some(total + sep);
    let time = ui.input(|i| i.time);
    let offset = app.ticker.scroll.advance(time, response.hovered() || !scrolls, cycle);
    let start = rect.left() - offset;
    let painter = ui.painter_at(rect);
    let copies = if scrolls { 2 } else { 1 };
    for copy in 0..copies {
        let mut x = start + copy as f32 * cycle.unwrap_or(0.0);
        for (entry, galley) in entries.iter().zip(&galleys) {
            let w = galley.size().x;
            if x + w >= rect.left() && x <= rect.right() {
                let at = egui::pos2(x, rect.center().y - galley.size().y / 2.0);
                if entry.symbol == selected {
                    let back = Rect::from_min_size(at, galley.size()).expand2(Vec2::new(3.0, 1.0));
                    painter.rect_filled(back, 3.0, ui.visuals().selection.bg_fill.gamma_multiply(0.5));
                }
                painter.galley(at, galley.clone(), text_colour);
            }
            x += w + sep;
        }
    }
    let under = |pos: Option<egui::Pos2>| {
        pos.and_then(|p| item_at(&widths, sep, cycle, p.x - start))
            .and_then(|i| entries.get(i))
    };
    let hovered = under(response.hover_pos());
    if response.clicked() {
        *pick = under(response.interact_pointer_pos()).map(|e| e.symbol.clone());
    }
    if response.secondary_clicked() {
        app.ticker.menu = under(response.interact_pointer_pos()).map(|e| e.symbol.clone());
    }
    let menu_item = app
        .ticker
        .menu
        .as_ref()
        .and_then(|s| list.iter().find(|a| &a.symbol == s))
        .cloned();
    let response = match hovered {
        Some(entry) => {
            let hint = match &entry.name {
                Some(name) => format!("{} {name}", entry.symbol),
                None => entry.symbol.clone(),
            };
            response.on_hover_text(hint)
        }
        None => response,
    };
    response.context_menu(|ui| match &menu_item {
        Some(item) => context_menu(ui, item, remove, add),
        None => {
            ui.close();
        }
    });
    if scrolls && !response.hovered() && ui.ctx().input(|i| i.viewport().focused.unwrap_or(true)) {
        ui.ctx().request_repaint_after(FRAME);
    }
}

/// The right-click menu of an entry.
fn context_menu(ui: &mut Ui, item: &AttentionItem, remove: &mut Option<String>, add: &mut Option<String>) {
    match item.reason {
        AttentionReason::Watched(_) => {
            if ui.button(ZH.watch_remove).clicked() {
                *remove = Some(item.symbol.clone());
                ui.close();
            }
        }
        AttentionReason::HeldOnly => {
            if ui.button(ZH.watch_add_item).clicked() {
                *add = Some(item.symbol.clone());
                ui.close();
            }
        }
    }
}

/// The words that say why `error` stopped an addition.
fn error_text(error: WatchError) -> &'static str {
    match error {
        WatchError::NotAShare => ZH.watch_not_a_share,
        WatchError::Duplicate => ZH.watch_duplicate,
        WatchError::PlayerFull => ZH.watch_player_full,
    }
}

/// The plus button and the field it opens.
fn add_button(app: &mut ChanApp, ui: &mut Ui, add: &mut Option<String>) {
    let may_add = app.chan.watchlist.player_may_add();
    let mut chosen: Option<String> = None;
    let button = ui.add_enabled_ui(may_add, |ui| {
        ui.menu_button(ZH.watch_add, |ui| {
            ui.set_min_width(220.0);
            ui.label(ZH.watch_add_title);
            let field = ui.add(
                egui::TextEdit::singleline(&mut app.chan.add_input)
                    .hint_text(ZH.watch_add_hint)
                    .desired_width(200.0),
            );
            let typed = app.chan.add_input.trim().to_string();
            for item in app.trading.instruments.search(&typed).into_iter().take(SUGGESTIONS) {
                if ui.button(format!("{} {}", item.symbol, item.name)).clicked() {
                    chosen = Some(item.symbol.clone());
                }
            }
            let enter = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if enter || ui.button(ZH.watch_add_confirm).clicked() {
                chosen = Some(typed);
            }
            if let Some(error) = app.chan.add_error {
                ui.label(RichText::new(error_text(error)).color(theme::WARN));
            }
            if chosen.is_some() {
                ui.close();
            }
        })
    });
    if !may_add {
        button.response.on_hover_text(ZH.watch_player_full);
    }
    if let Some(symbol) = chosen {
        *add = Some(symbol);
    }
}

/// Puts a symbol on the watch list as the player's.
fn add_symbol(app: &mut ChanApp, symbol: &str) {
    match app.chan.watchlist.add(symbol, AddedBy::Player, now_us(), None) {
        Ok(()) => {
            app.chan.add_input.clear();
            app.chan.add_error = None;
        }
        Err(e) => app.chan.add_error = Some(e),
    }
}

/// Takes a symbol off the watch list; when the character put it there, the feed says so.
fn remove_symbol(app: &mut ChanApp, symbol: &str) {
    let by = app.chan.watchlist.get(symbol).map(|i| i.by);
    if app.chan.watchlist.remove(symbol) && by == Some(AddedBy::Chan) {
        let mut m = Message::new(
            now_us(),
            Speaker::System,
            format!("{}：{symbol}", ZH.watch_removed_chan),
        );
        m.symbol = Some(symbol.to_string());
        app.chan.messages.push(m);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn px(text: &str) -> Price {
        text.parse().unwrap()
    }

    fn item(symbol: &str, name: Option<&str>, last: Option<&str>, pct: Option<f64>) -> TickItem {
        TickItem {
            symbol: symbol.into(),
            name: name.map(str::to_string),
            last: last.map(px),
            pct,
        }
    }

    #[test]
    fn an_entry_reads_name_price_arrow_and_change_without_the_code() {
        assert_eq!(
            item_text(&item("600036", Some("招商银行"), Some("44.95"), Some(2.3412))),
            "招商银行 44.95 ▲ +2.34%"
        );
        assert_eq!(
            item_text(&item("000001", Some("平安银行"), Some("11.31"), Some(-0.8))),
            "平安银行 11.31 ▼ -0.80%"
        );
        assert_eq!(
            item_text(&item("000002", Some("万科A"), Some("8.00"), Some(0.001))),
            "万科A 8.00 0.00%"
        );
        assert_eq!(
            item_text(&item("600519", Some("贵州茅台"), Some("1523.10"), None)),
            "贵州茅台 1,523.10"
        );
        // Without a name the code stands in for it.
        assert_eq!(item_text(&item("300750", None, None, None)), "300750");
        assert_eq!(SEPARATOR, "   ");
    }

    #[test]
    fn the_change_is_against_the_previous_close() {
        let pct = change_pct(px("1010.00"), Some(px("1000"))).unwrap();
        assert!((pct - 1.0).abs() < 1e-9);
        assert!(change_pct(px("9"), Some(px("10"))).unwrap() < 0.0);
        assert_eq!(change_pct(px("9"), None), None);
        assert_eq!(change_pct(px("9"), Some(px("0"))), None);
        assert_eq!(trend(Some(0.0049)), Trend::Flat);
        assert_eq!(trend(Some(-0.005)), Trend::Down);
        assert_eq!(trend(None), Trend::Flat);
    }

    #[test]
    fn the_entry_under_the_pointer_is_found_in_every_copy() {
        let widths = [50.0, 30.0, 40.0];
        let sep = 10.0;
        assert_eq!(item_at(&widths, sep, None, 0.0), Some(0));
        assert_eq!(item_at(&widths, sep, None, 49.9), Some(0));
        assert_eq!(item_at(&widths, sep, None, 55.0), None, "between two entries");
        assert_eq!(item_at(&widths, sep, None, 60.0), Some(1));
        assert_eq!(item_at(&widths, sep, None, 100.0), Some(2));
        assert_eq!(item_at(&widths, sep, None, 145.0), None, "past the last");
        // Scrolling, the entries come round every 150 points (140 of entries and one separator).
        let cycle = Some(150.0);
        assert_eq!(item_at(&widths, sep, cycle, 150.0 + 60.0), Some(1));
        assert_eq!(item_at(&widths, sep, cycle, -150.0 + 101.0), Some(2));
        assert_eq!(item_at(&widths, sep, cycle, 145.0), None);
    }
}
