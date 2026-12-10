//! The panels that open beside the strip of drawing tools: the palette, where the player chooses the
//! colour of what they draw next, and the four ways the arrow tool points.
//!
//! A panel belongs to a button of the strip and stands at its right; at most one is open. A press
//! anywhere outside closes it, and that press still does what it does there, so that the player who
//! picked the arrow tool may draw with it at once, without choosing a way first. The colour stays
//! for every object drawn until another is chosen ([`crate::chan::drawings::DrawingStore::pen`]); it
//! changes no drawing that exists, whose colour is in its properties.

use egui::ecolor::HsvaGamma;
use egui::{Color32, Context, Id, Mesh, Order, Painter, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Ui, Vec2};
use kunlun_trading_app::model::chart_objects::DrawTool;
use kunlun_trading_app::theme;

use crate::app::ChanApp;
use crate::chan::drawings::dir_name;
use crate::i18n::ZH;
use crate::ui::colors::{SWATCHES, SWATCH_ROW};
use crate::ui::draw_tools::{self, StripButton};
use crate::ui::drawing_dialog::ARROW_DIRS;

/// A panel beside the strip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flyout {
    /// The colours of what is drawn next
    Palette,
    /// The ways the arrow tool points
    Arrow,
}

/// Side of a colour of the palette.
const SWATCH: f32 = 20.0;
/// Space between two colours of the palette.
const SWATCH_GAP: f32 = 4.0;
/// Width of the palette.
const PALETTE_WIDTH: f32 = SWATCH_ROW as f32 * (SWATCH + SWATCH_GAP) - SWATCH_GAP;
/// Height of the square of the picker, where the colour gets greyer to the left and darker downwards.
const SHADES_HEIGHT: f32 = 130.0;
/// Height of the bar of the picker that holds the hues.
const HUES_HEIGHT: f32 = 16.0;
/// Where the picker stands before a colour was chosen: a full red.
const FIRST_PICK: HsvaGamma = HsvaGamma {
    h: 0.0,
    s: 1.0,
    v: 1.0,
    a: 1.0,
};
/// Side of the icon of a way.
const WAY_ICON: f32 = 14.0;

impl Flyout {
    /// Whether `button` of the strip is the one the panel belongs to.
    fn is_of(self, button: StripButton) -> bool {
        match self {
            Flyout::Palette => button == StripButton::Colour,
            Flyout::Arrow => matches!(button, StripButton::Tool(Some(DrawTool::Arrow(_)))),
        }
    }
}

/// Opens `flyout`, or closes it when it is the one that is open.
pub fn toggle(app: &mut ChanApp, flyout: Flyout) {
    let ui = &mut app.drawing_ui;
    ui.flyout = (ui.flyout != Some(flyout)).then_some(flyout);
}

/// Shows the open panel beside its button and does what is chosen in it.
pub fn show(app: &mut ChanApp, ctx: &Context) {
    let Some(flyout) = app.drawing_ui.flyout else {
        return;
    };
    let button = app.drawing_ui.strip.iter().find(|(b, _)| flyout.is_of(*b));
    let Some(button) = button.map(|(_, rect)| *rect) else {
        app.drawing_ui.flyout = None;
        return;
    };
    let mut done = false;
    let area = egui::Area::new(Id::new(("kc_draw_flyout", flyout == Flyout::Palette)))
        .order(Order::Foreground)
        .fixed_pos(Pos2::new(button.right() + 4.0, button.top()))
        .show(ctx, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                done = match flyout {
                    Flyout::Palette => palette(app, ui),
                    Flyout::Arrow => ways(app, ui),
                };
            });
        });
    // A press on the button itself is the button's to handle: it closes the panel on its release.
    let (pressed, at) = ctx.input(|i| (i.pointer.any_pressed(), i.pointer.interact_pos()));
    let on_button = at.is_some_and(|at| button.contains(at));
    if done || (pressed && !area.response.contains_pointer() && !on_button) {
        app.drawing_ui.flyout = None;
    }
}

/// The colours to click, the picker for any other, and the way back to the colour of each tool;
/// whether the choice is made, which a colour being picked is not.
fn palette(app: &mut ChanApp, ui: &mut Ui) -> bool {
    let pen = app.chan.drawings.pen();
    let mut done = false;
    ui.set_width(PALETTE_WIDTH);
    ui.label(egui::RichText::new(ZH.draw_color).color(theme::HINT));
    ui.spacing_mut().item_spacing = Vec2::splat(SWATCH_GAP);
    for row in SWATCHES.chunks(SWATCH_ROW) {
        ui.horizontal(|ui| {
            for swatch in row {
                let rgb = [swatch.r(), swatch.g(), swatch.b()];
                if swatch_button(ui, *swatch, pen == Some(rgb)) {
                    app.chan.drawings.set_pen(Some(rgb));
                    done = true;
                }
            }
        });
    }
    let mut at = place_of(app.drawing_ui.picked, pen);
    if picker(ui, &mut at) {
        app.chan.drawings.set_pen(Some(rgb(at)));
    }
    app.drawing_ui.picked = Some(at);
    if ui.selectable_label(pen.is_none(), ZH.draw_color_default).clicked() {
        app.chan.drawings.set_pen(None);
        done = true;
    }
    done
}

/// One colour of the palette, ringed while it is `chosen`; whether it was clicked.
fn swatch_button(ui: &mut Ui, color: Color32, chosen: bool) -> bool {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(SWATCH), Sense::CLICK);
    let ink = ui.visuals().strong_text_color();
    let painter = ui.painter();
    if chosen {
        painter.rect_stroke(rect, 3.0, Stroke::new(1.5_f32, ink), StrokeKind::Inside);
    }
    let shrink = if chosen || response.hovered() { 3.0 } else { 1.0 };
    painter.rect_filled(rect.shrink(shrink), 2.0, color);
    response.clicked()
}

/// The RGB of a place of the picker.
fn rgb(at: HsvaGamma) -> [u8; 3] {
    let color = Color32::from(at);
    [color.r(), color.g(), color.b()]
}

/// Where the picker stands for `pen`: where it stood (`last`) as long as that is the pen's colour,
/// since a grey has no hue of its own and would move the picker back to red.
fn place_of(last: Option<HsvaGamma>, pen: Option<[u8; 3]>) -> HsvaGamma {
    match (last, pen) {
        (last, None) => last.unwrap_or(FIRST_PICK),
        (Some(last), Some(pen)) if rgb(last) == pen => last,
        (_, Some([r, g, b])) => HsvaGamma::from(Color32::from_rgb(r, g, b)),
    }
}

/// The picker of any colour: a square of the shades of a hue and a bar of the hues under it, both
/// clicked or dragged; whether the player moved it.
fn picker(ui: &mut Ui, at: &mut HsvaGamma) -> bool {
    let before = *at;
    let sense = Sense::CLICK | Sense::DRAG;
    let ring = |painter: &Painter, center: Pos2, color: Color32| {
        painter.circle_filled(center, 6.0, color);
        painter.circle_stroke(center, 6.0, Stroke::new(2.0_f32, Color32::WHITE));
        painter.circle_stroke(center, 7.5, Stroke::new(1.0_f32, Color32::BLACK));
    };
    let (shades, response) = ui.allocate_exact_size(Vec2::new(PALETTE_WIDTH, SHADES_HEIGHT), sense);
    if let Some(p) = response.interact_pointer_pos() {
        at.s = ((p.x - shades.left()) / shades.width()).clamp(0.0, 1.0);
        at.v = 1.0 - ((p.y - shades.top()) / shades.height()).clamp(0.0, 1.0);
    }
    let (hues, response) = ui.allocate_exact_size(Vec2::new(PALETTE_WIDTH, HUES_HEIGHT), sense);
    if let Some(p) = response.interact_pointer_pos() {
        at.h = ((p.x - hues.left()) / hues.width()).clamp(0.0, 1.0);
    }
    let hue = |h: f32| HsvaGamma { h, ..FIRST_PICK };
    let painter = ui.painter();
    gradient(painter, shades, (16, 16), |x, y| {
        Color32::from(HsvaGamma {
            s: x,
            v: 1.0 - y,
            ..hue(at.h)
        })
    });
    gradient(painter, hues, (36, 1), |x, _| Color32::from(hue(x)));
    let spot = shades.left_top() + shades.size() * Vec2::new(at.s, 1.0 - at.v);
    ring(painter, spot, Color32::from(*at));
    let spot = Pos2::new(hues.left() + hues.width() * at.h, hues.center().y);
    ring(painter, spot, Color32::from(hue(at.h)));
    *at != before
}

/// Fills `rect` with the colours `color_at` gives for the fractions of its width and height, blended
/// between the corners of `columns` by `rows` cells.
fn gradient(painter: &Painter, rect: Rect, (columns, rows): (u32, u32), color_at: impl Fn(f32, f32) -> Color32) {
    let mut mesh = Mesh::default();
    for row in 0..=rows {
        for column in 0..=columns {
            let (x, y) = (column as f32 / columns as f32, row as f32 / rows as f32);
            mesh.colored_vertex(rect.left_top() + rect.size() * Vec2::new(x, y), color_at(x, y));
            if column < columns && row < rows {
                let here = row * (columns + 1) + column;
                let below = here + columns + 1;
                mesh.add_triangle(here, here + 1, below);
                mesh.add_triangle(below, here + 1, below + 1);
            }
        }
    }
    painter.add(Shape::mesh(mesh));
}

/// The four ways, each with its icon; whether one was chosen. The choice picks the arrow tool.
fn ways(app: &mut ChanApp, ui: &mut Ui) -> bool {
    let mut done = false;
    for dir in ARROW_DIRS {
        let tool = DrawTool::Arrow(dir);
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(WAY_ICON), Sense::hover());
            let ink = ui.visuals().widgets.inactive.fg_stroke.color;
            draw_tools::icon(ui.painter(), rect, Some(tool), ink);
            if ui
                .selectable_label(app.drawing_ui.arrow == dir, dir_name(dir))
                .clicked()
            {
                app.drawing_ui.arrow = dir;
                app.chan.drawings.set_tool(Some(tool));
                done = true;
            }
        });
    }
    done
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_picker_stands_on_the_pens_colour_and_keeps_its_hue_on_a_grey() {
        assert_eq!(place_of(None, None), FIRST_PICK);
        for pen in [[255, 160, 60], [1, 2, 3], [86, 156, 236], [255, 255, 255], [0, 0, 0]] {
            assert_eq!(rgb(place_of(None, Some(pen))), pen);
        }
        // Dragged to the grey side of a blue: the colour has no hue, the picker keeps the blue's.
        let grey = HsvaGamma {
            h: 0.6,
            s: 0.0,
            v: 0.5,
            a: 1.0,
        };
        assert_eq!(place_of(Some(grey), Some(rgb(grey))), grey);
        assert_eq!(place_of(Some(grey), None), grey);
        // Another colour chosen meanwhile moves it.
        assert_eq!(rgb(place_of(Some(grey), Some([240, 90, 90]))), [240, 90, 90]);
    }

    #[test]
    fn the_swatches_are_all_different_and_fill_their_rows() {
        let all: std::collections::BTreeSet<[u8; 4]> = SWATCHES.iter().map(|c| c.to_array()).collect();
        assert_eq!(all.len(), SWATCHES.len());
        assert_eq!(SWATCHES.len() % SWATCH_ROW, 0);
    }
}
