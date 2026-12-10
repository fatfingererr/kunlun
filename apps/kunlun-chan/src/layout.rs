//! The window's layout: top bar, the character at the left, the trading forms and tabs
//! (the messages among them) at the right, the chart with the watch strip above it and the chat
//! under it in the middle.

use kunlun_trading_app::model::timefmt::now_us;
use kunlun_trading_app::ui as trading_ui;

use crate::app::ChanApp;
use crate::character::still::ChartArea;
use crate::ui::{
    about, bullbear_strip, character_panel, chat_panel, draw_flyouts, draw_tools, drawing_delete, drawing_dialog,
    drawing_menu, explain_bubble, help, messages, settings, top_bar, watch_ticker,
};

/// Size of the window's inner area at start, in points.
pub const WINDOW_SIZE: [f32; 2] = [1735.0, 920.0];
/// The smallest size the window can be dragged to.
pub const MIN_WINDOW_SIZE: [f32; 2] = [1130.0, 680.0];
/// Width of the character column.
pub const LEFT_WIDTH: f32 = 340.0;
/// Width of the strip of drawing tools left of the chart.
pub const DRAW_TOOLS_WIDTH: f32 = 30.0;
/// Width of the trading column at start.
pub const RIGHT_WIDTH: f32 = 460.0;
/// The narrowest the trading column can be dragged to.
pub const RIGHT_MIN_WIDTH: f32 = 400.0;
/// Height of the tabs at the bottom of the trading column at start.
pub const RIGHT_TABS_HEIGHT: f32 = 420.0;
/// The narrowest the chart is left at the smallest window.
pub const CHART_MIN_WIDTH: f32 = 360.0;
/// The height the chat leaves the chart, its strips and the bars above and below them.
pub const CHAT_LEAVES: f32 = 250.0;

/// Draws the whole window except the pieces the trading App adds around it.
pub fn show(app: &mut ChanApp, ctx: &egui::Context) {
    top_bar::show(app, ctx);
    settings::window(app, ctx);
    help::window(app, ctx);
    about::show(app, ctx);
    // Logged out: the trading App's login block alone, in the middle of the window.
    if !app.trading.is_logged_in() {
        app.character.set_chart_area(None);
        trading_ui::announce_banner::show(&mut app.trading, ctx);
        app.trading.begin_body();
        egui::CentralPanel::default().show(ctx, |ui| trading_ui::login::screen(&mut app.trading, ui));
        return;
    }
    // Panels are laid out in the order they are added: full-width bars first, then the sides, then
    // what sits between them.
    trading_ui::announce_banner::show(&mut app.trading, ctx);
    egui::SidePanel::left("kc_left")
        .exact_width(LEFT_WIDTH)
        .resizable(false)
        .show(ctx, |ui| character_panel::show(app, ui));
    egui::SidePanel::right("kc_right")
        .default_width(RIGHT_WIDTH)
        .min_width(RIGHT_MIN_WIDTH)
        .resizable(true)
        .show(ctx, |ui| right_column(app, ui));
    let chat_max = (ctx.content_rect().height() - CHAT_LEAVES).max(120.0);
    egui::TopBottomPanel::bottom("kc_chat")
        .resizable(true)
        .default_height(chat_panel::HEIGHT.min(chat_max))
        .min_height(120.0)
        .max_height(chat_max)
        .show(ctx, |ui| chat_panel::show(app, ui));
    egui::TopBottomPanel::top("kc_watch").show(ctx, |ui| watch_ticker::show(app, ui));
    let symbol = app.trading.order_form.symbol.trim().to_string();
    let mut strip = std::mem::take(&mut app.strip);
    let bull_bear = bullbear_strip::value(app, &mut strip, &symbol);
    app.strip = strip;
    if let Some(bb) = bull_bear {
        egui::TopBottomPanel::top("kc_bullbear")
            .exact_height(bullbear_strip::HEIGHT)
            .show(ctx, |ui| bullbear_strip::show(ui, &bb));
    }
    egui::SidePanel::left("kc_draw_tools")
        .exact_width(DRAW_TOOLS_WIDTH)
        .resizable(false)
        .frame(egui::Frame::side_top_panel(&ctx.style()).inner_margin(egui::Margin::symmetric(2, 6)))
        .show(ctx, |ui| {
            ui.set_min_height(ui.available_height());
            draw_tools::show(app, ui);
        });
    app.trading.begin_body();
    let chart = egui::CentralPanel::default().show(ctx, |ui| trading_ui::chart::show(&mut app.trading, ui));
    // Her eyes follow the pointer over the chart, and her hand points at the height of a right
    // click on it, in the next frame.
    app.character.set_chart_area(Some(ChartArea {
        rect: chart.response.rect,
        layer: chart.response.layer_id,
    }));
    app.explain.set_chart(chart.response.rect);
    // The dialogs the forms and tabs open (the target dialog from a position's row, the open and
    // close order window, the instrument finder), then the subscriptions they asked for.
    trading_ui::target_dialog::window(&mut app.trading, ctx);
    trading_ui::trade_ticket::window(&mut app.trading, ctx);
    trading_ui::instrument_finder::window(&mut app.trading, ctx);
    app.trading.sync_dialog_market();
    // The properties and the menu of a drawing, over the chart and the list that open them.
    let now = now_us();
    drawing_dialog::window(app, ctx, now);
    drawing_menu::chart_menu(app, ctx, now);
    draw_flyouts::show(app, ctx);
    drawing_delete::menu(app, ctx);
    drawing_delete::confirm(app, ctx, now);
    // Over all of it, the bubble of an explanation, with the pointer to itself alone.
    explain_bubble::show(app, ctx);
}

/// The trading column: the order, replace and cancel forms above and the tabs below them, the
/// messages tab first.
fn right_column(app: &mut ChanApp, ui: &mut egui::Ui) {
    egui::TopBottomPanel::bottom("kc_right_tabs")
        .resizable(true)
        .default_height(RIGHT_TABS_HEIGHT)
        .min_height(160.0)
        .show_inside(ui, |ui| {
            // Filled to its full height, so a short tab does not shrink the panel.
            ui.set_min_height(ui.available_height());
            messages::sync_tab(app);
            trading_ui::tabs::show(&mut app.trading, ui);
            if app.trading.host_tab_selected() {
                messages::show(app, ui);
            }
        });
    egui::ScrollArea::vertical().id_salt("kc_trade").show(ui, |ui| {
        // Where the order form is, so that a press on it is known to be the player's.
        let form = ui
            .scope(|ui| trading_ui::order_form::show(&mut app.trading, ui))
            .response
            .rect;
        app.explain.set_form(form.intersect(ui.clip_rect()));
        // The keyboard is in a field of the form when the widget that has it lies inside the form.
        let typing = ui
            .ctx()
            .memory(|m| m.focused())
            .and_then(|id| ui.ctx().read_response(id))
            .is_some_and(|r| form.intersects(r.rect));
        app.explain.set_form_focus(typing);
        ui.separator();
        trading_ui::amend_form::show_replace(&mut app.trading, ui);
        ui.separator();
        trading_ui::amend_form::show_cancel(&mut app.trading, ui);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_layout_constants_leave_room_for_the_chart() {
        const { assert!(MIN_WINDOW_SIZE[0] - LEFT_WIDTH - RIGHT_MIN_WIDTH - DRAW_TOOLS_WIDTH >= CHART_MIN_WIDTH) };
        // At start the chart has room too, and the chat gets its whole height.
        const { assert!(WINDOW_SIZE[0] - LEFT_WIDTH - RIGHT_WIDTH - DRAW_TOOLS_WIDTH >= CHART_MIN_WIDTH) };
        const { assert!(WINDOW_SIZE[1] - CHAT_LEAVES >= chat_panel::HEIGHT) };
    }
}
