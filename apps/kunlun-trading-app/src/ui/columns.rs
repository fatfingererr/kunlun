//! The `设置` button at the top of a tab ([`settings_button`]), with the `导出` button right of it on
//! the tabs that export their table ([`settings_row`], [`super::export`]), and its menu: a tick box per column
//! of the tab's tables, named by its header, ticked while it is shown, and `全部显示` under each
//! table, which is off while it shows every column. The positions tab lists its summary
//! (`汇总`) and its table (`表格`) side by side, each under its title; the other tabs have one table.
//!
//! - The column a table always shows ([`crate::model::columns::Table::fixed`]: `商品`, `币别`,
//!   `消息`) is ticked and off, `固定显示` on hover.
//! - The plan's risk columns say on hover that they are shown while the server provides risk
//!   control (`服务器提供风控时显示`).
//! - The menu stays open while boxes are ticked and closes on a click outside it or on Escape.
//!   Every change takes effect at once and is kept for the account logged in, on this computer,
//!   for its next login ([`crate::app::TradingApp::save_columns`]); the button's hover says so
//!   (`选择要显示的列，按账号保存在本机`).

use egui::containers::menu::{MenuButton, MenuConfig};
use egui::{Button, Checkbox, PopupCloseBehavior, RichText, TextWrapMode, Ui};

use super::export::Pick;
use crate::app::TradingApp;
use crate::i18n::Texts;
use crate::model::columns::{HiddenColumns, Table, PLAN_RISK_COLUMNS};

/// One table of a tab's menu: the headers of its columns, in the order of [`Table::columns`], and
/// its title when the tab lists more than one.
pub(crate) struct Group<'a> {
    pub table: Table,
    pub title: Option<&'static str>,
    pub headers: &'a [&'static str],
}

/// Draws the `设置` row at the top of a tab: the button and its menu of the `groups`' columns, then
/// the `导出` button ([`super::export::button`]). A change is kept for the account at once
/// ([`TradingApp::save_columns`]); returns what was picked in the `导出` menu.
pub(crate) fn settings_row(app: &mut TradingApp, ui: &mut Ui, groups: &[Group]) -> Option<Pick> {
    let t = app.t();
    let (changed, pick) = ui
        .horizontal(|ui| {
            let changed = settings_button(ui, t, &mut app.hidden_columns, groups);
            (changed, super::export::button(ui, t, &app.exports))
        })
        .inner;
    if changed {
        app.save_columns();
    }
    pick
}

/// Draws the `设置` button and its menu of the `groups`' columns; returns whether a column was
/// shown or hidden.
pub(crate) fn settings_button(ui: &mut Ui, t: &Texts, hidden: &mut HiddenColumns, groups: &[Group]) -> bool {
    let mut changed = false;
    let config = MenuConfig::new().close_behavior(PopupCloseBehavior::CloseOnClickOutside);
    let (button, _) = MenuButton::new(t.cols_settings).config(config).ui(ui, |ui| {
        // Labels keep one line: the menu widens to the tables side by side.
        ui.style_mut().wrap_mode = Some(TextWrapMode::Extend);
        ui.horizontal_top(|ui| {
            for g in groups {
                changed |= ui.vertical(|ui| group(ui, t, hidden, g)).inner;
            }
        });
    });
    button.on_hover_text(t.cols_settings_hint);
    changed
}

/// The tick boxes of one table and its `全部显示`; returns whether a column was shown or hidden.
fn group(ui: &mut Ui, t: &Texts, hidden: &mut HiddenColumns, g: &Group) -> bool {
    let mut changed = false;
    if let Some(title) = g.title {
        ui.label(RichText::new(title).strong());
    }
    for (column, header) in g.table.columns().iter().zip(g.headers) {
        let fixed = g.table.fixed() == Some(*column);
        let mut shown = hidden.shown(g.table, column);
        let tick = ui.add_enabled(!fixed, Checkbox::new(&mut shown, *header));
        if tick.changed() {
            changed |= hidden.set(g.table, column, shown);
        }
        if fixed {
            tick.on_disabled_hover_text(t.cols_fixed);
        } else if g.table == Table::Plan && PLAN_RISK_COLUMNS.contains(column) {
            tick.on_hover_text(t.cols_risk_only);
        }
    }
    // Space, not a separator: one takes the menu's whole width, which then grows every frame.
    ui.add_space(4.0);
    if ui
        .add_enabled(hidden.any_hidden(g.table), Button::new(t.cols_show_all))
        .clicked()
    {
        changed |= hidden.show_all(g.table);
    }
    changed
}

#[cfg(test)]
mod tests {
    use crate::i18n::{EN, ZH_CN};

    #[test]
    fn the_menu_has_its_texts() {
        let t = &ZH_CN;
        assert_eq!(
            (t.cols_settings, t.cols_settings_hint, t.cols_fixed, t.cols_show_all),
            ("设置", "选择要显示的列，按账号保存在本机", "固定显示", "全部显示")
        );
        assert_eq!(
            (t.cols_summary, t.cols_table, t.cols_risk_only),
            ("汇总", "表格", "服务器提供风控时显示")
        );
        assert_eq!(
            (EN.cols_settings, EN.cols_show_all, EN.cols_fixed),
            ("Settings", "Show all", "Always shown")
        );
    }
}
