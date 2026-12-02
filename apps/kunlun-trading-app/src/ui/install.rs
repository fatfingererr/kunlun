//! The dialog that installs a downloaded version ([`dialog`]), an `egui::Modal` over the whole
//! window while [`InstallFlow`] is not idle.
//!
//! | Flow | The dialog shows |
//! |---|---|
//! | asked from the About window | `安装 {v}？`; while logged in, the number of open orders with what happens to them (they stay on the server and are not canceled; log in again after the restart) and, during A-share trading hours ([`a_share_trading_hours`]), a warning in the warning colour; the buttons "Restart and install", "Install at next start" and "Cancel" |
//! | asked at the start, before the login | `安装 {v}？` with "Restart and install" and "Later": no trading connection exists yet |
//! | starting | a spinner while the apply step starts; the window closes once it reports |
//! | failed | why the apply step did not take over, and "Close"; the App goes on and the version stays ready to install |
//!
//! A click outside the dialog or Escape cancels a question ("Later" at the start); nothing else
//! closes it while the apply step starts.

use egui::{Id, Modal, RichText, Ui};

use super::error;
use crate::app::{Conn, InstallFlow, TradingApp};
use crate::i18n::Texts;
use crate::model::market::a_share_trading_hours;
use crate::model::timefmt::now_us;
use crate::theme;
use crate::update::handoff::HandoffError;
use crate::update::UpdateStatus;

/// Widest the dialog grows; longer lines wrap.
const WIDTH: f32 = 420.0;

/// What a button of the dialog asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pick {
    Now,
    Later,
    Close,
}

/// Draws the dialog while installing is asked for or under way.
pub fn dialog(app: &mut TradingApp, ctx: &egui::Context) {
    if matches!(app.install, InstallFlow::Idle) {
        return;
    }
    let t = app.t();
    let version = match app.updater.status() {
        UpdateStatus::Ready(v) => v.to_string(),
        _ => app.updater.staged().map_or_else(String::new, |s| s.to.to_string()),
    };
    let mut pick = None;
    let response = Modal::new(Id::new("install_update")).show(ctx, |ui| {
        ui.set_max_width(WIDTH);
        ui.heading(t.update_install_prompt.replace("{v}", &version));
        ui.add_space(6.0);
        match &app.install {
            InstallFlow::Confirm { at_start } => {
                pick = question(ui, t, app, *at_start);
            }
            InstallFlow::Starting(_) | InstallFlow::Closing => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(t.update_starting);
                });
            }
            InstallFlow::Failed(e) => {
                error(ui, t.update_start_failed.replace("{reason}", &failure_text(t, e)));
                ui.add_space(6.0);
                if ui.button(t.close).clicked() {
                    pick = Some(Pick::Close);
                }
            }
            InstallFlow::Idle => {}
        }
    });
    let asking = matches!(app.install, InstallFlow::Confirm { .. } | InstallFlow::Failed(_));
    if pick.is_none() && asking && response.should_close() {
        pick = Some(match app.install {
            InstallFlow::Confirm { at_start: true } => Pick::Later,
            _ => Pick::Close,
        });
    }
    match pick {
        Some(Pick::Now) => app.install_now(),
        Some(Pick::Later) => app.install_later(),
        Some(Pick::Close) => app.close_install(),
        None => {}
    }
}

/// The question and its buttons.
fn question(ui: &mut Ui, t: &Texts, app: &TradingApp, at_start: bool) -> Option<Pick> {
    if matches!(app.conn, Conn::Active(_)) {
        ui.label(
            t.update_open_orders
                .replace("{n}", &app.orders.open_count().to_string()),
        );
        if a_share_trading_hours(app.market.market_state(), now_us()) {
            ui.add_space(4.0);
            ui.label(RichText::new(t.update_trading_hours).color(theme::WARN).strong());
        }
        ui.add_space(6.0);
    }
    let mut pick = None;
    ui.horizontal(|ui| {
        if ui.button(RichText::new(t.update_install_now).strong()).clicked() {
            pick = Some(Pick::Now);
        }
        if at_start {
            if ui.button(t.update_later).clicked() {
                pick = Some(Pick::Later);
            }
        } else {
            if ui.button(t.update_install_later).clicked() {
                pick = Some(Pick::Later);
            }
            if ui.button(t.update_cancel).clicked() {
                pick = Some(Pick::Close);
            }
        }
    });
    pick
}

/// Why the apply step did not take over.
pub(crate) fn failure_text(t: &Texts, e: &HandoffError) -> String {
    match e {
        HandoffError::NotStaged => t.update_reason_verify.to_string(),
        HandoffError::Copy(_) => t.update_err_disk.to_string(),
        HandoffError::Start(_) | HandoffError::Ended(_) => t.update_reason_start.to_string(),
        HandoffError::Silent(_) => t.update_handoff_silent.to_string(),
    }
}
