//! The top bar: the clock, the settings menu, the connection's state and, while logged in, the
//! logout button, the account and the connection light with the round trip; at the right end the
//! button of the list of keys.

use std::time::Duration;

use egui::{Align, Layout, RichText, Sense};
use kunlun_client::{ConnState, Describe, Lang};
use kunlun_trading_app::i18n::weekdays;
use kunlun_trading_app::model::timefmt::{clock, now_us};
use kunlun_trading_app::theme;

use crate::app::ChanApp;
use crate::i18n::ZH;

/// Radius of the connection light.
const LIGHT_RADIUS: f32 = 5.0;
/// A round trip under this is good (green), in milliseconds.
const SLOW_MS: u128 = 100;
/// A round trip under this is slow (yellow); above it is poor (red), in milliseconds.
const POOR_MS: u128 = 300;

/// Colour of the connection light for a state and its last round trip.
fn light_color(state: ConnState, rtt: Option<Duration>) -> egui::Color32 {
    match (state, rtt) {
        (ConnState::LoggedIn, Some(r)) if r.as_millis() < SLOW_MS => theme::OK,
        (ConnState::LoggedIn, Some(r)) if r.as_millis() < POOR_MS => theme::PENDING,
        (ConnState::LoggedIn, Some(_)) => theme::WARN,
        (ConnState::LoggedIn, None) => theme::HINT,
        _ => theme::WARN,
    }
}

/// Draws the top bar.
pub fn show(app: &mut ChanApp, ctx: &egui::Context) {
    let mut logout = false;
    let mut open_settings = false;
    let mut open_ai = false;
    let mut open_about = false;
    let help_open = &mut app.help_open;
    let mut hotkeys = |ui: &mut egui::Ui| {
        if ui.button(ZH.help_title).on_hover_text(ZH.help_key_f1).clicked() {
            *help_open = !*help_open;
        }
    };
    egui::TopBottomPanel::top("kc_top").show(ctx, |ui| {
        ui.horizontal(|ui| {
            let now = now_us();
            ui.monospace(clock(now, weekdays(Lang::ZhCn)));
            ui.ctx()
                .request_repaint_after(Duration::from_micros(1_000_000 - now % 1_000_000));
            ui.separator();
            ui.menu_button(ZH.menu_settings, |ui| {
                if ui.button(ZH.menu_workspace).clicked() {
                    open_settings = true;
                    ui.close();
                }
                if ui.button(ZH.menu_ai).clicked() {
                    open_ai = true;
                    ui.close();
                }
                if ui.button(crate::i18n::named(ZH.menu_about)).clicked() {
                    open_about = true;
                    ui.close();
                }
            });
            ui.separator();
            let Some(session) = app.trading.session() else {
                ui.label(RichText::new(ZH.logged_out).color(theme::HINT));
                ui.with_layout(Layout::right_to_left(Align::Center), hotkeys);
                return;
            };
            let state = session.state();
            let color = match state {
                ConnState::LoggedIn => theme::OK,
                ConnState::Connecting | ConnState::Reconnecting => theme::PENDING,
                ConnState::Closed => theme::WARN,
            };
            ui.label(RichText::new(state.describe(Lang::ZhCn)).color(color));
            if ui.button(ZH.logout).clicked() {
                logout = true;
            }
            ui.separator();
            ui.label(format!(
                "{}: {}",
                ZH.account,
                session.account().map(|a| a.to_string()).unwrap_or_default()
            ));
            let rtt = session.last_rtt();
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                hotkeys(ui);
                if let Some(r) = rtt.filter(|_| state == ConnState::LoggedIn) {
                    ui.monospace(format!("{} ms", r.as_millis()));
                }
                let (rect, _) = ui.allocate_exact_size(egui::Vec2::splat(2.0 * LIGHT_RADIUS), Sense::hover());
                ui.painter()
                    .circle_filled(rect.center(), LIGHT_RADIUS, light_color(state, rtt));
            });
        });
    });
    if open_about {
        app.about_open = true;
    }
    if open_settings || open_ai {
        let root = app.chan.config.workspace_root.clone();
        app.settings.open_with(root.as_deref());
        app.settings.tab = if open_ai {
            crate::ui::settings::SettingsTab::Ai
        } else {
            crate::ui::settings::SettingsTab::Folder
        };
    }
    if logout {
        app.trading.logout();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_light_turns_from_green_through_yellow_to_red_with_the_round_trip() {
        let ms = |v| Some(Duration::from_millis(v));
        assert_eq!(light_color(ConnState::LoggedIn, ms(99)), theme::OK);
        assert_eq!(light_color(ConnState::LoggedIn, ms(100)), theme::PENDING);
        assert_eq!(light_color(ConnState::LoggedIn, ms(300)), theme::WARN);
        assert_eq!(light_color(ConnState::LoggedIn, None), theme::HINT);
        assert_eq!(light_color(ConnState::Reconnecting, ms(10)), theme::WARN);
    }
}
