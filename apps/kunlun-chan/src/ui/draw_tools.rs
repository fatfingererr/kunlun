//! The strip of drawing tools left of the chart: the pointer, the colour of what is drawn next, and
//! the seven tools (rectangle, filled rectangle, horizontal line, vertical line, trend line, arrow,
//! text), one button each.
//!
//! The colour button opens the palette beside it and shows the colour chosen, or four colours while
//! every tool draws in its own. The arrow button picks the arrow tool, pointing the way it pointed
//! last, and opens the four ways beside it ([`super::draw_flyouts`]).
//!
//! The icons are drawn with the painter, not with letters or symbols, so that they do not depend on
//! what the embedded font holds; a tooltip names each tool. The tool picked is the drawing store's
//! ([`crate::chan::drawings::DrawingStore::tool`]); the window hands it to the chart, which lets go
//! of it once an object is drawn. Picking the tool that is already picked, or the pointer, goes back
//! to the pointer. Below the tools are two more buttons: one hides every drawing from the chart
//! (and shows them again), the other opens the choice of what to delete ([`super::drawing_delete`]).
//! The buttons sense clicks without taking the keyboard's focus, so that a click on one does not
//! stop the space bar from pausing her. Without a symbol on the chart the strip is grey.

use egui::{Color32, Painter, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Ui, Vec2};
use kunlun_trading_app::model::chart_objects::{ArrowDir, DrawTool};
use kunlun_trading_app::theme;

use crate::app::ChanApp;
use crate::i18n::ZH;
use crate::ui::draw_flyouts::{self, Flyout};
use crate::ui::{drawing_delete, drawing_list};

/// The tools in the order of the strip, each with its tooltip; `None` is the pointer, and the arrow
/// stands for the arrows pointing any way.
const TOOLS: [(Option<DrawTool>, &str); 8] = [
    (None, ZH.draw_tool_pointer),
    (Some(DrawTool::Rect), ZH.draw_tool_rect),
    (Some(DrawTool::FilledRect), ZH.draw_tool_filled_rect),
    (Some(DrawTool::HLine), ZH.draw_tool_hline),
    (Some(DrawTool::VLine), ZH.draw_tool_vline),
    (Some(DrawTool::Trend), ZH.draw_tool_trend),
    (Some(DrawTool::Arrow(ArrowDir::Up)), ZH.draw_tool_arrow),
    (Some(DrawTool::Text), ZH.draw_tool_text),
];

/// Side of a button.
const BUTTON: f32 = 24.0;
/// Space between two buttons.
const GAP: f32 = 4.0;

/// `tool` with the way an arrow points left out: what tells the buttons of the strip apart.
fn any_way(tool: Option<DrawTool>) -> Option<DrawTool> {
    match tool {
        Some(DrawTool::Arrow(_)) => Some(DrawTool::Arrow(ArrowDir::Up)),
        other => other,
    }
}

/// The tooltip of a tool; `None` is the pointer.
pub fn label(tool: Option<DrawTool>) -> &'static str {
    let tool = any_way(tool);
    TOOLS.iter().find(|(t, _)| *t == tool).map_or("", |(_, label)| label)
}

/// A button of the strip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StripButton {
    /// Picks a tool; `None` is the pointer
    Tool(Option<DrawTool>),
    /// Opens the colours of what is drawn next
    Colour,
    /// Hides every drawing from the chart, or shows them again
    HideAll,
    /// Opens the choice of what to delete
    Delete,
}

/// The eye of the button that hides every drawing, slashed while they are hidden.
fn hide_all_icon(painter: &Painter, rect: Rect, ink: Color32, hidden: bool) {
    drawing_list::eye(painter, rect.expand(2.0), ink, hidden);
}

/// The square of the colour button: the colour chosen, or four of them while there is none.
fn colour_icon(painter: &Painter, rect: Rect, ink: Color32, (pen, usable): (Option<[u8; 3]>, bool)) {
    let square = rect.expand(1.0);
    let shade = |c: Color32| if usable { c } else { c.gamma_multiply(0.4) };
    match pen {
        Some([r, g, b]) => {
            painter.rect_filled(square, 2.0, shade(Color32::from_rgb(r, g, b)));
        }
        None => {
            let c = square.center();
            for (corner, color) in [
                (square.left_top(), theme::BUY),
                (square.right_top(), theme::PENDING),
                (square.right_bottom(), theme::OK),
                (square.left_bottom(), theme::SELL),
            ] {
                painter.rect_filled(Rect::from_two_pos(corner, c), 0.0, shade(color));
            }
        }
    }
    painter.rect_stroke(square, 2.0, Stroke::new(1.0_f32, ink), StrokeKind::Outside);
}

/// The wastebasket of the delete button.
fn delete_icon(painter: &Painter, rect: Rect, ink: Color32) {
    let stroke = Stroke::new(1.5_f32, ink);
    let c = rect.center();
    let (w, h) = (rect.width(), rect.height());
    let lid_y = rect.top() + 0.2 * h;
    painter.line_segment(
        [Pos2::new(c.x - 0.45 * w, lid_y), Pos2::new(c.x + 0.45 * w, lid_y)],
        stroke,
    );
    painter.line_segment(
        [
            Pos2::new(c.x - 0.12 * w, rect.top() + 0.05 * h),
            Pos2::new(c.x + 0.12 * w, rect.top() + 0.05 * h),
        ],
        stroke,
    );
    let body = Rect::from_min_max(
        Pos2::new(c.x - 0.33 * w, lid_y + 1.0),
        Pos2::new(c.x + 0.33 * w, rect.bottom()),
    );
    painter.rect_stroke(body, 1.0, stroke, StrokeKind::Inside);
}

/// Draws the strip into `ui`: the pointer, the colour button and the tools, then the switch that hides
/// every drawing and the button that deletes some. A tool that is clicked is picked, which also shows the drawings
/// again (a drawing made while they are hidden could not be seen); the strip keeps where it put its
/// buttons, for [`super::drawing_dialog::DrawingUi::strip_button`].
pub fn show(app: &mut ChanApp, ui: &mut Ui) {
    let usable = app.trading.chart_symbol().is_some();
    let picked = app.chan.drawings.tool();
    let hidden = app.chan.drawings.hide_all();
    let deleting = app.drawing_ui.delete_menu.is_some();
    let pen = app.chan.drawings.pen();
    let choosing = app.drawing_ui.flyout == Some(Flyout::Palette);
    // The arrow points the way of the tool in hand, or the way it pointed last.
    let arrow = match picked {
        Some(DrawTool::Arrow(dir)) => dir,
        _ => app.drawing_ui.arrow,
    };
    let mut click = None;
    let mut rects = Vec::new();
    ui.add_enabled_ui(usable, |ui| {
        ui.vertical_centered(|ui| {
            let mut button = |ui: &mut Ui, which: StripButton, label: &str, on: bool| -> bool {
                if ui.available_height() < BUTTON {
                    return false;
                }
                let (rect, response) = ui.allocate_exact_size(Vec2::splat(BUTTON), Sense::CLICK);
                rects.push((which, rect));
                let visuals = ui.visuals();
                let fill = if on {
                    visuals.selection.bg_fill
                } else if response.hovered() && usable {
                    visuals.widgets.hovered.bg_fill
                } else {
                    Color32::TRANSPARENT
                };
                let ink = if !usable {
                    visuals.widgets.noninteractive.fg_stroke.color.gamma_multiply(0.5)
                } else if on {
                    visuals.selection.stroke.color
                } else {
                    visuals.widgets.inactive.fg_stroke.color
                };
                ui.painter().rect_filled(rect, 3.0, fill);
                let inner = rect.shrink(5.0);
                match which {
                    StripButton::Tool(tool) => icon(ui.painter(), inner, tool, ink),
                    StripButton::Colour => colour_icon(ui.painter(), inner, ink, (pen, usable)),
                    StripButton::HideAll => hide_all_icon(ui.painter(), inner, ink, hidden),
                    StripButton::Delete => delete_icon(ui.painter(), inner, ink),
                }
                let clicked = response.on_hover_text(label).clicked();
                ui.add_space(GAP - ui.spacing().item_spacing.y);
                clicked
            };
            for (tool, label) in TOOLS {
                let on = tool == any_way(picked);
                let tool = match tool {
                    Some(DrawTool::Arrow(_)) => Some(DrawTool::Arrow(arrow)),
                    other => other,
                };
                if button(ui, StripButton::Tool(tool), label, on) {
                    click = Some(StripButton::Tool(tool));
                }
                // The colour stands right under the pointer.
                if tool.is_none() && button(ui, StripButton::Colour, ZH.draw_color, choosing) {
                    click = Some(StripButton::Colour);
                }
            }
            ui.add_space(GAP);
            let label = if hidden { ZH.draw_show_all } else { ZH.draw_hide_all };
            if button(ui, StripButton::HideAll, label, hidden) {
                click = Some(StripButton::HideAll);
            }
            if button(ui, StripButton::Delete, ZH.draw_delete, deleting) {
                click = Some(StripButton::Delete);
            }
        });
    });
    app.drawing_ui.strip = rects;
    match click {
        Some(StripButton::Tool(tool)) => {
            let again = tool == picked;
            app.chan.drawings.set_tool(if again { None } else { tool });
            if tool.is_some() {
                app.chan.drawings.set_hide_all(false);
            }
            if matches!(tool, Some(DrawTool::Arrow(_))) {
                app.drawing_ui.flyout = (!again).then_some(Flyout::Arrow);
            }
        }
        Some(StripButton::Colour) => draw_flyouts::toggle(app, Flyout::Palette),
        Some(StripButton::HideAll) => app.chan.drawings.set_hide_all(!hidden),
        Some(StripButton::Delete) => drawing_delete::toggle_menu(app),
        None => {}
    }
}

/// Draws the icon of `tool` (`None`: the pointer) in `rect` with `ink`.
pub(crate) fn icon(painter: &Painter, rect: Rect, tool: Option<DrawTool>, ink: Color32) {
    let stroke = Stroke::new(1.5_f32, ink);
    match tool {
        None => {
            let (l, t, r, b) = (rect.left(), rect.top(), rect.right(), rect.bottom());
            let w = rect.width();
            painter.add(Shape::convex_polygon(
                vec![
                    Pos2::new(l + 0.1 * w, t),
                    Pos2::new(l + 0.1 * w, b - 0.1 * w),
                    Pos2::new(l + 0.35 * w, b - 0.35 * w),
                    Pos2::new(r - 0.1 * w, b - 0.35 * w),
                ],
                ink,
                Stroke::NONE,
            ));
        }
        Some(DrawTool::Rect) => {
            painter.rect_stroke(rect.shrink2(Vec2::new(0.0, 1.0)), 0.0, stroke, StrokeKind::Inside);
        }
        Some(DrawTool::FilledRect) => {
            let r = rect.shrink2(Vec2::new(0.0, 1.0));
            painter.rect_filled(r, 0.0, ink.gamma_multiply(0.35));
            painter.rect_stroke(r, 0.0, stroke, StrokeKind::Inside);
        }
        Some(DrawTool::HLine) => {
            painter.line_segment([rect.left_center(), rect.right_center()], stroke);
            painter.circle_filled(rect.center(), 2.0, ink);
        }
        Some(DrawTool::VLine) => {
            painter.line_segment([rect.center_top(), rect.center_bottom()], stroke);
            painter.circle_filled(rect.center(), 2.0, ink);
        }
        Some(DrawTool::Trend) => {
            painter.line_segment([rect.left_bottom(), rect.right_top()], stroke);
            painter.circle_filled(rect.left_bottom(), 2.0, ink);
            painter.circle_filled(rect.right_top(), 2.0, ink);
        }
        Some(DrawTool::Text) => {
            painter.line_segment([rect.left_top(), rect.right_top()], stroke);
            painter.line_segment([rect.center_top(), rect.center_bottom()], stroke);
        }
        Some(DrawTool::Arrow(dir)) => {
            let (tip, end) = match dir {
                ArrowDir::Up => (rect.center_top(), rect.center_bottom()),
                ArrowDir::Down => (rect.center_bottom(), rect.center_top()),
                ArrowDir::Left => (rect.left_center(), rect.right_center()),
                ArrowDir::Right => (rect.right_center(), rect.left_center()),
            };
            let back = end - tip;
            let (base, across) = (tip + back * 0.5, Vec2::new(back.y, back.x) * 0.4);
            painter.add(Shape::convex_polygon(
                vec![tip, base + across, base - across],
                ink,
                Stroke::NONE,
            ));
            painter.line_segment([base, end], Stroke::new(rect.width() * 0.25, ink));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_strip_has_the_pointer_and_the_seven_tools_each_with_a_name() {
        assert_eq!(TOOLS.len(), 8);
        assert_eq!(TOOLS[0].0, None);
        let tools: Vec<DrawTool> = TOOLS.iter().filter_map(|(t, _)| *t).collect();
        assert_eq!(
            tools,
            [
                DrawTool::Rect,
                DrawTool::FilledRect,
                DrawTool::HLine,
                DrawTool::VLine,
                DrawTool::Trend,
                DrawTool::Arrow(ArrowDir::Up),
                DrawTool::Text
            ]
        );
        let names: std::collections::BTreeSet<&str> = TOOLS.iter().map(|(_, n)| *n).collect();
        assert_eq!(names.len(), 8, "no two tools share a name");
        assert!(names.iter().all(|n| !n.is_empty()));
        assert_eq!(label(Some(DrawTool::HLine)), ZH.draw_tool_hline);
        assert_eq!(label(None), ZH.draw_tool_pointer);
        assert_eq!(label(Some(DrawTool::Arrow(ArrowDir::Left))), ZH.draw_tool_arrow);
    }

    #[test]
    fn the_buttons_fit_the_strip_and_the_room_it_has_at_the_smallest_window() {
        // The tools with the colour among them, a gap, and the two buttons below them.
        let height = (TOOLS.len() + 3) as f32 * (BUTTON + GAP) + GAP;
        const { assert!(crate::layout::DRAW_TOOLS_WIDTH >= BUTTON + 6.0) };
        assert!(height < crate::layout::MIN_WINDOW_SIZE[1] * 0.5, "{height}");
    }
}
