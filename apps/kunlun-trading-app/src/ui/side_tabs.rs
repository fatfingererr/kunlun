//! Tab bar of the left panel while logged in: `交易` (the new order, replace and cancel forms) and
//! `任务` (the account's tasks, [`super::tasks`]).
//!
//! - `交易` carries a dot in the warning colour while the order form's symbol was filled from
//!   elsewhere (a table, a task's name) as the tasks tab was open
//!   ([`TradingApp::note_form_written`]); hovering it says so. Opening the tab takes the dot away.
//!   A right click on the chart, a ClOrdID clicked in the order list and the side keys open `交易`
//!   instead.
//! - `任务` counts the tasks in progress (`任务 (2)`, the bare title without any) and takes the
//!   warning colour after a list assigned, changed substantively, finished or dropped a task, until
//!   the tab is opened.

use egui::{RichText, Ui};

use crate::app::{SideTab, TradingApp};
use crate::i18n::Texts;
use crate::theme;

/// The title of the tasks tab with `open` tasks in progress: `任务 (2)`, or `任务`.
pub(crate) fn tasks_title(t: &Texts, open: usize) -> String {
    if open > 0 {
        format!("{} ({open})", t.side_tasks)
    } else {
        t.side_tasks.to_string()
    }
}

/// Draws the tab bar; a click opens a tab ([`TradingApp::set_side_tab`]).
pub fn show(app: &mut TradingApp, ui: &mut Ui) {
    let t = app.t();
    let mut picked = None;
    ui.horizontal(|ui| {
        let trade = ui.selectable_label(app.side_tab == SideTab::Trade, RichText::new(t.side_trade).strong());
        if trade.clicked() {
            picked = Some(SideTab::Trade);
        }
        if app.trade_hint && app.side_tab != SideTab::Trade {
            trade.on_hover_text(t.side_trade_hint);
            ui.label(RichText::new("•").strong().color(theme::WARN))
                .on_hover_text(t.side_trade_hint);
        }
        let mut title = RichText::new(tasks_title(t, app.tasks.open_count())).strong();
        if app.tasks.alert() && app.side_tab != SideTab::Tasks {
            title = title.color(theme::WARN);
        }
        if ui.selectable_label(app.side_tab == SideTab::Tasks, title).clicked() {
            picked = Some(SideTab::Tasks);
        }
    });
    if let Some(tab) = picked {
        app.set_side_tab(tab);
    }
}
