//! What the player can do with one drawing from a menu: open its properties, hide or show it, lock
//! or unlock it, copy it, delete it; a drawing an explanation made can also be kept, which takes it
//! out of that explanation.
//!
//! The same items serve the right click on a row of the list (a context menu of the row) and the
//! right click on a drawing of the chart, which the trading App reports as a request; that one is
//! shown at the point of the click in a layer of its own, so that neither the chart's right click
//! nor her pointing hand takes it for a click on the chart. [`run`] does what an item asks through
//! the drawing store, and tells the player in the messages when the store refuses.

use egui::{Context, Id, Order, Pos2, Ui};

use crate::app::ChanApp;
use crate::chan::drawings::{Actor, Drawing, DrawingCommand, DrawingPatch};
use crate::i18n::ZH;
use crate::ui::drawing_dialog;

/// What an item of the menu asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Show the properties
    Properties,
    /// Hide the drawing (it stays in the list)
    Hide,
    /// Show a hidden drawing
    Show,
    /// Lock the drawing
    Lock,
    /// Unlock the drawing
    Unlock,
    /// Make a copy beside it
    Copy,
    /// Delete it into the trash
    Delete,
    /// Take it out of the explanation that made it, so that it stays like a drawing of the player
    Keep,
}

/// Draws the items for `drawing` into `ui`, and returns the one that was clicked.
pub fn items(ui: &mut Ui, drawing: &Drawing) -> Option<Action> {
    let mut asked = None;
    let mut item = |ui: &mut Ui, label: &str, action: Action| {
        if ui.button(label).clicked() {
            asked = Some(action);
        }
    };
    item(ui, ZH.draw_menu_properties, Action::Properties);
    if drawing.hidden {
        item(ui, ZH.draw_menu_show, Action::Show);
    } else {
        item(ui, ZH.draw_menu_hide, Action::Hide);
    }
    if drawing.locked {
        item(ui, ZH.draw_menu_unlock, Action::Unlock);
    } else {
        item(ui, ZH.draw_menu_lock, Action::Lock);
    }
    item(ui, ZH.draw_menu_copy, Action::Copy);
    if drawing.group.is_some() {
        item(ui, ZH.draw_menu_keep, Action::Keep);
    }
    item(ui, ZH.draw_menu_delete, Action::Delete);
    asked
}

/// Does what `action` asks of drawing `id` at `now_us`; a refusal is told in the messages.
pub fn run(app: &mut ChanApp, id: u64, action: Action, now_us: u64) {
    let store = &mut app.chan.drawings;
    let toggle = |patch: DrawingPatch| DrawingCommand::Update {
        id,
        patch,
        base_updated_us: None,
    };
    let result = match action {
        Action::Properties => {
            drawing_dialog::open(app, id, false, now_us);
            return;
        }
        Action::Hide | Action::Show => store
            .apply(
                toggle(DrawingPatch {
                    hidden: Some(action == Action::Hide),
                    ..DrawingPatch::default()
                }),
                Actor::Player,
                now_us,
            )
            .map(|_| ()),
        Action::Lock | Action::Unlock => store
            .apply(
                toggle(DrawingPatch {
                    locked: Some(action == Action::Lock),
                    ..DrawingPatch::default()
                }),
                Actor::Player,
                now_us,
            )
            .map(|_| ()),
        Action::Copy => store.duplicate(id, now_us).map(|copy| store.select(Some(copy))),
        Action::Delete => store
            .apply(DrawingCommand::Delete { id }, Actor::Player, now_us)
            .map(|_| ()),
        Action::Keep => store.leave_group(id),
    };
    if let Err(e) = result {
        app.tell_drawing_error(e, now_us);
    }
}

/// Shows the menu the right click on a drawing of the chart asked for, until an item is clicked,
/// the player clicks elsewhere, or the drawing is gone.
pub fn chart_menu(app: &mut ChanApp, ctx: &Context, now_us: u64) {
    let Some((id, at)) = app.drawing_ui.menu else {
        return;
    };
    let Some(drawing) = app.chan.drawings.get(id).cloned() else {
        app.drawing_ui.menu = None;
        return;
    };
    let mut asked = None;
    let area = egui::Area::new(Id::new("kc_drawing_menu"))
        .order(Order::Foreground)
        .fixed_pos(Pos2::new(at.0, at.1))
        .show(ctx, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_min_width(96.0);
                asked = items(ui, &drawing);
            });
        });
    let outside = ctx.input(|i| i.pointer.any_pressed()) && !area.response.contains_pointer();
    if asked.is_some() || outside {
        app.drawing_ui.menu = None;
    }
    if let Some(action) = asked {
        run(app, id, action, now_us);
    }
}
