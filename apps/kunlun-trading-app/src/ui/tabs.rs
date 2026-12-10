//! Tab bar of the central panel: orders, positions (with the number of rows the positions tab
//! lists), plan (with the number of symbols that have an active target or a setting of the manager
//! in the risk plan), funds (the trading limits per currency), notifications (with the unread
//! count), system log. The FIX reports tab
//! ("Reply") is commented out of the bar; its view and the report log behind it are kept.
//!
//! A host program may add a tab of its own in front of them (`TradingApp::host_tab`); the bar
//! selects it like the others and the host draws its content below the bar.
//!
//! The tabs' top edge can be dragged like the left panel's right one: up makes the tabs taller,
//! down lower, between [`TABS_MIN_HEIGHT`] and what leaves the chart [`CHART_MIN_HEIGHT`]
//! ([`resize_edge`]). The height dragged is kept for the session; a window too low for it draws
//! the tabs lower without forgetting it.

use egui::{Context, CursorIcon, Id, LayerId, Rect, RichText, Sense, Ui, UiBuilder, Vec2};

use crate::app::{Tab, TradingApp, CHART_MIN_HEIGHT, TABS_MIN_HEIGHT};
use crate::model::positions::{held_count, plan_count};
use crate::model::timefmt::now_us;
use crate::theme;

/// Draws the tab bar and the selected tab.
pub fn show(app: &mut TradingApp, ui: &mut Ui) {
    // A host tab that is gone leaves the orders selected.
    if app.tab == Tab::Host && app.host_tab.is_none() {
        app.tab = Tab::Orders;
    }
    let t = app.t();
    ui.horizontal(|ui| {
        // The count is the number of orders not finished yet; none shows the bare title.
        let open = app.orders.open_count();
        let orders = if open > 0 {
            format!("{} ({open})", t.tab_orders)
        } else {
            t.tab_orders.to_string()
        };
        let all = app.positions.rows(&app.live, now_us(), app.last_disconnect_us);
        let held = held_count(&all);
        let positions = if held > 0 {
            format!("{} ({held})", t.tab_positions)
        } else {
            t.tab_positions.to_string()
        };
        let planned = plan_count(&app.positions.targets, app.positions.risk.plan());
        let plan = if planned > 0 {
            format!("{} ({planned})", t.tab_plan)
        } else {
            t.tab_plan.to_string()
        };
        // let reports = format!("{} ({})", t.tab_reports, app.reports.len());
        let unread = app.notices.unread();
        let notices = if unread > 0 && app.tab != Tab::Notices {
            RichText::new(format!("{} ({unread})", t.tab_notices)).color(theme::WARN)
        } else {
            RichText::new(t.tab_notices)
        };
        if let Some(host) = &app.host_tab {
            let title = if host.alert && app.tab != Tab::Host {
                RichText::new(host.title.clone()).color(theme::WARN)
            } else {
                RichText::new(host.title.clone())
            };
            ui.selectable_value(&mut app.tab, Tab::Host, title);
        }
        ui.selectable_value(&mut app.tab, Tab::Orders, orders);
        ui.selectable_value(&mut app.tab, Tab::Positions, positions);
        ui.selectable_value(&mut app.tab, Tab::Plan, plan);
        ui.selectable_value(&mut app.tab, Tab::Funds, t.tab_funds);
        // ui.selectable_value(&mut app.tab, Tab::Reports, reports);
        ui.selectable_value(&mut app.tab, Tab::Notices, notices);
        ui.selectable_value(&mut app.tab, Tab::Log, t.tab_log);
    });
    ui.separator();
    match app.tab {
        Tab::Orders => super::orders::show(app, ui),
        Tab::Positions => super::positions::show(app, ui),
        Tab::Plan => super::plan::show(app, ui),
        Tab::Funds => super::funds::show(app, ui),
        Tab::Reports => super::reports::show(app, ui),
        Tab::Notices => {
            app.notices.mark_read();
            super::notices::show(app, ui);
        }
        Tab::Log => super::log_view::show(app, ui),
        Tab::Host => {}
    }
}

/// The height the bottom tabs are drawn at: `wanted`, within [`TABS_MIN_HEIGHT`] and what leaves
/// the chart [`CHART_MIN_HEIGHT`] of the `room` both share.
pub(crate) fn height_in(wanted: f32, room: f32) -> f32 {
    wanted.min(room - CHART_MIN_HEIGHT).max(TABS_MIN_HEIGHT)
}

/// The top edge of the bottom tabs (`panel`, drawn `shown` tall in a `room` they share with the
/// chart): dragging it up makes them taller, down lower ([`TradingApp::tabs_height`], held to
/// [`height_in`]); hovering it shows the resize cursor and lights the edge.
pub(crate) fn resize_edge(app: &mut TradingApp, ctx: &Context, panel: Rect, shown: f32, room: f32) {
    let id = Id::new("tabs_resize");
    let grab = ctx.style().interaction.resize_grab_radius_side;
    let edge = Rect::from_x_y_ranges(panel.x_range(), panel.top()..=panel.top()).expand2(Vec2::new(0.0, grab));
    // The edge's own id: the `Ui` registers itself under its id when it is dropped.
    let ui = Ui::new(
        ctx.clone(),
        id.with("ui"),
        UiBuilder::new().layer_id(LayerId::background()).max_rect(edge),
    );
    let response = ui.interact(edge, id, Sense::drag());
    if response.dragged() {
        app.tabs_height = height_in(shown - response.drag_delta().y, room);
    }
    if response.hovered() || response.dragged() {
        ctx.set_cursor_icon(CursorIcon::ResizeVertical);
        let widgets = &ui.visuals().widgets;
        let stroke = if response.dragged() {
            widgets.active.fg_stroke
        } else {
            widgets.hovered.fg_stroke
        };
        ui.painter().hline(panel.x_range(), panel.top(), stroke);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tabs_are_drawn_as_tall_as_dragged_within_their_room() {
        assert_eq!(height_in(250.0, 1_000.0), 250.0);
        assert_eq!(
            height_in(900.0, 1_000.0),
            1_000.0 - CHART_MIN_HEIGHT,
            "the chart keeps its room"
        );
        assert_eq!(height_in(20.0, 1_000.0), TABS_MIN_HEIGHT);
        assert_eq!(
            height_in(250.0, 200.0),
            TABS_MIN_HEIGHT,
            "a window too low: the tabs keep their least"
        );
    }
}
