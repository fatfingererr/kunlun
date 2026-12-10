//! Deleting several drawings at once, from the strip's delete button: the selected one, every one of
//! the chart's symbol, or every one she made; and putting away what an explanation drew.
//!
//! The button opens a small menu of the four choices; a choice that covers no drawing is grey. The
//! first three are not carried out at once: a window asks first, with the number of drawings it
//! covers. The fourth puts the drawings of the explanations away as the button under her reply does,
//! to be shown again, and asks nothing.
//! The deleted drawings go to the trash like any other (which keeps the last [`TRASH_MAX`] of each
//! symbol only, and the question says so). The two wide choices leave a locked drawing alone, as the player
//! locked it to keep it; the selected one is deleted even when locked, as with the Delete key.

use egui::{Align2, Context, Id, Order, Pos2};
use kunlun_trading_app::theme;

use crate::app::ChanApp;
use crate::chan::drawings::{Actor, DrawingCommand, Origin, TRASH_MAX};
use crate::i18n::{fill, ZH};

/// What a deletion covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteScope {
    /// The selected drawing
    Selected,
    /// The drawings of the symbol on the chart
    Symbol,
    /// The drawings she made, of every symbol
    Chan,
    /// The drawings explanations made, put away and not deleted
    Explain,
}

/// The drawings `scope` covers, as ids.
pub fn targets(app: &ChanApp, scope: DeleteScope) -> Vec<u64> {
    let store = &app.chan.drawings;
    match scope {
        DeleteScope::Selected => store.selected().into_iter().collect(),
        DeleteScope::Symbol => {
            let symbol = app.trading.chart_symbol();
            store
                .drawings()
                .iter()
                .filter(|d| symbol == Some(d.symbol.as_str()) && !d.locked)
                .map(|d| d.id)
                .collect()
        }
        DeleteScope::Chan => store
            .drawings()
            .iter()
            .filter(|d| d.origin == Origin::Chan && !d.locked)
            .map(|d| d.id)
            .collect(),
        DeleteScope::Explain => store
            .drawings()
            .iter()
            .filter(|d| d.group.is_some() && !d.locked)
            .map(|d| d.id)
            .collect(),
    }
}

/// Opens the menu of the choices beside the strip's delete button, or closes it when it is open.
pub fn toggle_menu(app: &mut ChanApp) {
    if app.drawing_ui.delete_menu.take().is_some() {
        return;
    }
    if let Some(rect) = app.drawing_ui.strip_button(crate::ui::draw_tools::StripButton::Delete) {
        app.drawing_ui.delete_menu = Some((rect.right() + 4.0, rect.top()));
    }
}

/// Lets go of the question, or else of the menu; whether there was one.
pub fn close(app: &mut ChanApp) -> bool {
    app.drawing_ui.confirm.take().is_some() || app.drawing_ui.delete_menu.take().is_some()
}

/// Shows the menu of the choices while it is open; a choice makes the question open.
pub fn menu(app: &mut ChanApp, ctx: &Context) {
    let Some((x, y)) = app.drawing_ui.delete_menu else {
        return;
    };
    let mut chosen = None;
    let area = egui::Area::new(Id::new("kc_drawing_delete_menu"))
        .order(Order::Foreground)
        .fixed_pos(Pos2::new(x, y))
        .show(ctx, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_min_width(96.0);
                for (scope, label) in [
                    (DeleteScope::Selected, ZH.draw_delete_selected),
                    (DeleteScope::Symbol, ZH.draw_delete_symbol),
                    (DeleteScope::Chan, ZH.draw_delete_chan),
                    (DeleteScope::Explain, ZH.draw_delete_explain),
                ] {
                    let any = !targets(app, scope).is_empty();
                    if ui.add_enabled(any, egui::Button::new(label)).clicked() {
                        chosen = Some(scope);
                    }
                }
            });
        });
    // A press on the button itself is the button's to handle: it closes the menu on its release.
    let on_button = app
        .drawing_ui
        .strip_button(crate::ui::draw_tools::StripButton::Delete)
        .zip(ctx.input(|i| i.pointer.interact_pos()))
        .is_some_and(|(rect, at)| rect.contains(at));
    let outside = ctx.input(|i| i.pointer.any_pressed()) && !area.response.contains_pointer() && !on_button;
    if chosen.is_some() || outside {
        app.drawing_ui.delete_menu = None;
    }
    match chosen {
        Some(DeleteScope::Explain) => crate::explain_stage::put_away_all(app),
        Some(scope) => app.drawing_ui.confirm = Some(scope),
        None => {}
    }
}

/// The question the window asks for `scope`, with the number of drawings it covers.
fn question(app: &ChanApp, scope: DeleteScope, count: usize) -> String {
    let n = count.to_string();
    match scope {
        DeleteScope::Selected => {
            let name = app
                .chan
                .drawings
                .selected()
                .and_then(|id| app.chan.drawings.get(id))
                .map_or("", |d| d.name.as_str());
            fill(ZH.drawing_delete_one, &[name])
        }
        DeleteScope::Symbol => fill(
            ZH.drawing_delete_symbol_many,
            &[app.trading.chart_symbol().unwrap_or_default(), &n],
        ),
        DeleteScope::Chan => fill(ZH.drawing_delete_chan_many, &[&n]),
        // Put away without a question.
        DeleteScope::Explain => String::new(),
    }
}

/// How many of the drawings `ids` belong to the symbol that has the most of them.
fn most_of_a_symbol(app: &ChanApp, ids: &[u64]) -> usize {
    let mut counts = std::collections::BTreeMap::new();
    for drawing in ids.iter().filter_map(|id| app.chan.drawings.get(*id)) {
        *counts.entry(drawing.symbol.as_str()).or_insert(0usize) += 1;
    }
    counts.into_values().max().unwrap_or(0)
}

/// Shows the question while it is open and deletes what it covers when the player agrees; it goes
/// away on its own when nothing is left to delete.
pub fn confirm(app: &mut ChanApp, ctx: &Context, now_us: u64) {
    let Some(scope) = app.drawing_ui.confirm else {
        return;
    };
    let ids = targets(app, scope);
    if ids.is_empty() {
        app.drawing_ui.confirm = None;
        return;
    }
    let text = question(app, scope, ids.len());
    let mut open = true;
    let (mut go, mut cancel) = (false, false);
    egui::Window::new(ZH.drawing_delete_title)
        .id(Id::new("kc_drawing_delete_confirm"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
        .show(ctx, |ui| {
            ui.label(&text);
            let mut note = ZH.drawing_delete_note.to_string();
            if scope != DeleteScope::Selected {
                note.push_str(ZH.drawing_delete_locked);
            }
            // More than the trash keeps: the note is a warning.
            let color = if most_of_a_symbol(app, &ids) > TRASH_MAX {
                theme::PENDING
            } else {
                theme::HINT
            };
            ui.label(egui::RichText::new(note).small().color(color));
            ui.horizontal(|ui| {
                go = ui.button(ZH.drawing_delete_go).clicked();
                cancel = ui.button(ZH.dlg_cancel).clicked();
            });
        });
    if go {
        app.drawing_ui.confirm = None;
        for id in ids {
            if let Err(e) = app
                .chan
                .drawings
                .apply(DrawingCommand::Delete { id }, Actor::Player, now_us)
            {
                app.tell_drawing_error(e, now_us);
            }
        }
    } else if cancel || !open {
        app.drawing_ui.confirm = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_question_names_what_it_covers() {
        assert_eq!(
            fill(ZH.drawing_delete_chan_many, &["3"]),
            "删除她画的全部图形（3 个）？"
        );
        assert_eq!(fill(ZH.drawing_delete_one, &["压力"]), "删除选中的图形「压力」？");
    }
}
