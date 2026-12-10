//! The list of the drawings at the foot of the left column, under her: one row for each drawing of
//! the symbol on the chart, the newest first. It follows the chart to another symbol.
//!
//! A row shows the colour and the kind of the drawing, its name with the description after it in a
//! lighter colour, who made it, and two switches, whether it is shown and whether it is locked. A
//! click on a row selects the drawing on the chart and opens its properties. A drawing the chart's
//! history does not reach is marked. The title row has the button that brings back the drawing of the
//! symbol deleted last, grey when there is none to bring back, and at its start a triangle that folds
//! the list to that row. The rows sense clicks without taking the keyboard's focus, so that a click
//! on one does not stop the space bar from pausing her.
//!
//! The drawings an explanation made stand under a row of their own, `讲解 HH:MM (N)` with the time of
//! the reply it explained, above the others; the row folds them, and they are indented.

use std::collections::BTreeSet;

use egui::{Align, Align2, Color32, FontId, Layout, Pos2, Rect, Sense, Shape, Stroke, Ui, Vec2};
use kunlun_trading_app::model::chart_objects::{DrawTool, Geometry};
use kunlun_trading_app::theme;

use crate::app::ChanApp;
use crate::chan::clock::hhmm;
use crate::chan::drawings::{Actor, Drawing, DrawingCommand, Origin};
use crate::i18n::{fill, ZH};
use crate::ui::colors::CHAN;
use crate::ui::drawing_dialog;
use crate::ui::drawing_menu::{self, Action};

/// The least height of the list.
pub const MIN_HEIGHT: f32 = 72.0;
/// Height of the title row.
const TITLE_HEIGHT: f32 = 22.0;
/// Height of a row.
const ROW_HEIGHT: f32 = 20.0;
/// Side of a switch of a row.
const SWITCH: f32 = 16.0;

/// The tool whose icon stands for `drawing`.
fn tool_of(drawing: &Drawing) -> DrawTool {
    match &drawing.shape {
        Geometry::HLine { .. } => DrawTool::HLine,
        Geometry::VLine { .. } => DrawTool::VLine,
        Geometry::Trend { .. } => DrawTool::Trend,
        Geometry::Rect { .. } if drawing.style.fill => DrawTool::FilledRect,
        Geometry::Rect { .. } => DrawTool::Rect,
        Geometry::Text { .. } => DrawTool::Text,
        Geometry::Arrow { dir, .. } => DrawTool::Arrow(*dir),
    }
}

/// The eye that says whether a drawing is shown; slashed while it is hidden.
pub(crate) fn eye(painter: &egui::Painter, rect: Rect, ink: Color32, hidden: bool) {
    let c = rect.center();
    let stroke = Stroke::new(1.2_f32, ink);
    painter.add(Shape::ellipse_stroke(c, Vec2::new(6.0, 3.5), stroke));
    painter.circle_filled(c, 1.8, ink);
    if hidden {
        painter.line_segment([c + Vec2::new(-6.0, 5.0), c + Vec2::new(6.0, -5.0)], stroke);
    }
}

/// The padlock that says whether a drawing is locked; the shackle stands open while it is not.
fn padlock(painter: &egui::Painter, rect: Rect, ink: Color32, locked: bool) {
    let c = rect.center();
    let stroke = Stroke::new(1.2_f32, ink);
    let body = Rect::from_center_size(c + Vec2::new(0.0, 2.5), Vec2::new(9.0, 6.0));
    painter.rect_filled(body, 1.0, ink);
    let left = body.left() + 1.5;
    let right = body.right() - 1.5;
    let top = body.top() - 4.0;
    painter.line_segment([Pos2::new(left, body.top()), Pos2::new(left, top)], stroke);
    painter.line_segment([Pos2::new(left, top), Pos2::new(right, top)], stroke);
    let end = if locked { body.top() } else { top + 2.0 };
    painter.line_segment([Pos2::new(right, top), Pos2::new(right, end)], stroke);
}

/// A triangle at `c` that points down, or right while `folded`.
fn triangle(painter: &egui::Painter, c: Pos2, folded: bool, ink: Color32) {
    let points = if folded {
        vec![
            c + Vec2::new(-2.5, -4.0),
            c + Vec2::new(-2.5, 4.0),
            c + Vec2::new(3.5, 0.0),
        ]
    } else {
        vec![
            c + Vec2::new(-4.0, -2.5),
            c + Vec2::new(4.0, -2.5),
            c + Vec2::new(0.0, 3.5),
        ]
    };
    painter.add(Shape::convex_polygon(points, ink, Stroke::NONE));
}

/// The row that stands over the drawings of one explanation; a click on it folds them.
fn group_header(ui: &mut Ui, group: u64, count: usize, folded: bool) -> bool {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(ui.available_width(), ROW_HEIGHT), Sense::CLICK);
    let visuals = ui.visuals();
    if response.hovered() {
        ui.painter().rect_filled(rect, 2.0, visuals.widgets.hovered.bg_fill);
    }
    triangle(
        ui.painter(),
        Pos2::new(rect.left() + 9.0, rect.center().y),
        folded,
        CHAN,
    );
    let text = fill(ZH.explain_group, &[&hhmm(group), &count.to_string()]);
    ui.painter().text(
        Pos2::new(rect.left() + 22.0, rect.center().y),
        Align2::LEFT_CENTER,
        text,
        FontId::proportional(12.0),
        CHAN,
    );
    response
        .on_hover_text(if folded { ZH.drawings_unfold } else { ZH.drawings_fold })
        .clicked()
}

/// The triangle at the start of the title row that folds the list to that row and unfolds it; it
/// points down while the list is open and right while it is folded.
fn fold_toggle(ui: &mut Ui, folded: &mut bool) {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(SWITCH), Sense::CLICK);
    let visuals = ui.visuals();
    let ink = if response.hovered() {
        visuals.widgets.hovered.fg_stroke.color
    } else {
        visuals.widgets.inactive.fg_stroke.color
    };
    triangle(ui.painter(), rect.center(), *folded, ink);
    let hint = if *folded { ZH.drawings_unfold } else { ZH.drawings_fold };
    if response.on_hover_text(hint).clicked() {
        *folded = !*folded;
    }
}

/// What a click on a row asks for.
enum Click {
    Open(u64),
    Switch(u64, Action),
    Menu(u64, Action),
    Fold(u64),
}

/// Draws the list into `ui` and does what the player clicks.
pub fn show(app: &mut ChanApp, ui: &mut Ui, now_us: u64) {
    let folded = app.drawing_ui.list_folded;
    // Filled to its full height, so a short list does not shrink the panel; a folded one is the
    // title row alone.
    if !folded {
        ui.set_min_height(ui.available_height());
    }
    let symbol = app.trading.chart_symbol().map(str::to_string);
    let rows: Vec<Drawing> = app
        .chan
        .drawings
        .drawings()
        .iter()
        .rev()
        .filter(|d| symbol.as_deref() == Some(d.symbol.as_str()))
        .cloned()
        .collect();
    let can_undo = symbol.as_deref().is_some_and(|s| app.chan.drawings.can_undo(s));
    let total = app.chan.drawings.drawings().len();
    let mut undo = false;
    let title = Vec2::new(ui.available_width(), TITLE_HEIGHT);
    ui.allocate_ui_with_layout(title, Layout::left_to_right(Align::Center), |ui| {
        fold_toggle(ui, &mut app.drawing_ui.list_folded);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            undo = ui
                .add_enabled(can_undo, egui::Button::new(ZH.drawings_undo))
                .on_hover_text(ZH.drawings_undo_hint)
                .clicked();
        });
    });
    if folded {
        if undo {
            undo_delete(app, now_us);
        }
        return;
    }
    ui.separator();
    if rows.is_empty() {
        let text = if total == 0 {
            ZH.drawings_empty
        } else {
            ZH.drawings_empty_here
        };
        ui.label(egui::RichText::new(text).color(theme::HINT));
    }
    let axis = (!rows.is_empty()).then(|| app.trading.chart_axis());
    let selected = app.chan.drawings.selected();
    let mut click = None;
    let folded_groups = app.drawing_ui.folded_groups.clone();
    egui::ScrollArea::vertical()
        .id_salt("kc_drawing_list")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let mut groups: Vec<u64> = rows.iter().filter_map(|d| d.group).collect();
            groups.sort_unstable_by(|a, b| b.cmp(a));
            groups.dedup();
            for group in groups {
                let of_group: Vec<&Drawing> = rows.iter().filter(|d| d.group == Some(group)).collect();
                let folded = folded_groups.contains(&group);
                if group_header(ui, group, of_group.len(), folded) {
                    click = Some(Click::Fold(group));
                }
                if folded {
                    continue;
                }
                ui.scope(|ui| {
                    ui.style_mut().visuals.indent_has_left_vline = false;
                    ui.indent(("kc_drawing_group", group), |ui| {
                        for d in of_group {
                            let placeable = axis.as_ref().is_none_or(|a| d.chart_object().is_placeable(a));
                            if let Some(c) = row(ui, d, selected == Some(d.id), placeable) {
                                click = Some(c);
                            }
                        }
                    });
                });
            }
            for d in rows.iter().filter(|d| d.group.is_none()) {
                let placeable = axis.as_ref().is_none_or(|a| d.chart_object().is_placeable(a));
                if let Some(c) = row(ui, d, selected == Some(d.id), placeable) {
                    click = Some(c);
                }
            }
        });
    match click {
        Some(Click::Open(id)) => drawing_dialog::open(app, id, false, now_us),
        Some(Click::Switch(id, action) | Click::Menu(id, action)) => drawing_menu::run(app, id, action, now_us),
        Some(Click::Fold(group)) => fold(&mut app.drawing_ui.folded_groups, group),
        None => {}
    }
    if undo {
        undo_delete(app, now_us);
    }
}

/// Folds `group` up, or opens it when it is folded.
fn fold(folded: &mut BTreeSet<u64>, group: u64) {
    if !folded.remove(&group) {
        folded.insert(group);
    }
}

/// Brings back the drawing of the chart's symbol deleted last; a refusal is told in the messages.
/// Without a symbol on the chart there is nothing to bring back to.
pub fn undo_delete(app: &mut ChanApp, now_us: u64) {
    let Some(symbol) = app.trading.chart_symbol().map(str::to_string) else {
        return;
    };
    match app
        .chan
        .drawings
        .apply(DrawingCommand::UndoDelete { symbol }, Actor::Player, now_us)
    {
        Ok(crate::chan::drawings::Applied::Restored { id }) => app.chan.drawings.select(Some(id)),
        Ok(_) => {}
        Err(e) => app.tell_drawing_error(e, now_us),
    }
}

/// One row of the list; what was clicked comes back.
fn row(ui: &mut Ui, d: &Drawing, selected: bool, placeable: bool) -> Option<Click> {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(ui.available_width(), ROW_HEIGHT), Sense::CLICK);
    let visuals = ui.visuals();
    let fill = if selected {
        visuals.selection.bg_fill
    } else if response.hovered() {
        visuals.widgets.hovered.bg_fill
    } else {
        Color32::TRANSPARENT
    };
    let ink = if d.hidden {
        theme::HINT.gamma_multiply(0.7)
    } else {
        visuals.widgets.inactive.fg_stroke.color
    };
    let painter = ui.painter();
    painter.rect_filled(rect, 2.0, fill);
    let mid = rect.center().y;
    // The colour of the drawing and the icon of its kind.
    let [r, g, b, a] = d.style.rgba;
    let swatch = Rect::from_center_size(Pos2::new(rect.left() + 9.0, mid), Vec2::splat(10.0));
    painter.rect_filled(swatch, 2.0, Color32::from_rgba_unmultiplied(r, g, b, a.max(80)));
    let icon_rect = Rect::from_center_size(Pos2::new(rect.left() + 28.0, mid), Vec2::splat(12.0));
    crate::ui::draw_tools::icon(painter, icon_rect, Some(tool_of(d)), ink);
    // The switches and the maker, from the right.
    let lock_rect = Rect::from_center_size(Pos2::new(rect.right() - 12.0, mid), Vec2::splat(SWITCH));
    let eye_rect = Rect::from_center_size(Pos2::new(rect.right() - 32.0, mid), Vec2::splat(SWITCH));
    let (maker, maker_color) = match d.origin {
        Origin::Chan => (ZH.tag_chan, CHAN),
        Origin::Player => (ZH.origin_player, ink),
    };
    let font = FontId::proportional(12.0);
    let maker_right = eye_rect.left() - 4.0;
    painter.text(
        Pos2::new(maker_right, mid),
        Align2::RIGHT_CENTER,
        maker,
        font.clone(),
        maker_color,
    );
    // The name, then what follows it, cut at the maker.
    let text_clip = Rect::from_min_max(
        Pos2::new(rect.left() + 40.0, rect.top()),
        Pos2::new(maker_right - 16.0, rect.bottom()),
    );
    let clipped = painter.with_clip_rect(text_clip);
    let mut x = text_clip.left();
    let mut parts: Vec<(String, Color32)> = Vec::new();
    parts.push((d.name.clone(), ink));
    if !d.description.is_empty() && d.description != d.name {
        parts.push((format!(" {}", d.description), theme::HINT));
    }
    if !placeable {
        parts.push((format!(" {}", ZH.drawings_out_of_range), theme::PENDING));
    }
    for (text, color) in parts {
        let galley = clipped.layout_no_wrap(text, font.clone(), color);
        let width = galley.size().x;
        clipped.galley(Pos2::new(x, mid - galley.size().y / 2.0), galley, color);
        x += width;
    }
    // The switches take their clicks before the row does.
    let id = response.id;
    let eye_response = ui.interact(eye_rect, id.with("eye"), Sense::CLICK);
    let lock_response = ui.interact(lock_rect, id.with("lock"), Sense::CLICK);
    let painter = ui.painter();
    let faint = |on: bool, hovered: bool| {
        if on || hovered {
            ink
        } else {
            ink.gamma_multiply(0.45)
        }
    };
    eye(painter, eye_rect, faint(d.hidden, eye_response.hovered()), d.hidden);
    padlock(painter, lock_rect, faint(d.locked, lock_response.hovered()), d.locked);
    let _ = response.clone().on_hover_text(&d.name);
    let mut menu = None;
    response.context_menu(|ui| {
        menu = drawing_menu::items(ui, d);
        if menu.is_some() {
            ui.close();
        }
    });
    if let Some(action) = menu {
        return Some(Click::Menu(d.id, action));
    }
    if eye_response
        .on_hover_text(if d.hidden { ZH.draw_menu_show } else { ZH.draw_menu_hide })
        .clicked()
    {
        return Some(Click::Switch(d.id, if d.hidden { Action::Show } else { Action::Hide }));
    }
    if lock_response
        .on_hover_text(if d.locked {
            ZH.draw_menu_unlock
        } else {
            ZH.draw_menu_lock
        })
        .clicked()
    {
        return Some(Click::Switch(
            d.id,
            if d.locked { Action::Unlock } else { Action::Lock },
        ));
    }
    response.clicked().then_some(Click::Open(d.id))
}
