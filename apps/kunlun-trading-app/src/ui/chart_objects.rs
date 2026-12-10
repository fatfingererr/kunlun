//! Draws the objects of a host on the chart ([`crate::model::chart_objects`]): lines, rectangles,
//! texts and arrows placed by time and price.
//!
//! The chart calls this at three points of its drawing order, each with the objects of the shown
//! symbol: [`draw_layer`] with [`Layer::Background`] under the candles (the objects whose style says
//! `background`, mostly filled rectangles), [`draw_layer`] with [`Layer::Foreground`] over the
//! candles and the fills and under the order and cost lines, so that the player's marks never hide
//! trading information, and [`draw_overlay`] over all lines, for the objects' labels, the price
//! boxes of horizontal lines, the edge marks of horizontal lines outside the plot and the handles of
//! the selected object.
//!
//! An object whose time lies before the axis's first day has no place and is not drawn. One that
//! lies outside the plot because the plot shows other times or prices is cut by the plot's edge; the
//! prices of the objects never change the plot's price range, so a horizontal line outside it has
//! no line, only a triangle and its price at the plot's top or bottom edge.
//!
//! A time that is not a slot of a shown day is drawn where [`DaysAxis::position_at`] snaps it to,
//! and a rectangle's corners may come in any order. Horizontal lines cross the whole plot, vertical
//! lines the whole height; a trend line with a ray runs on to the plot's edge. An arrow is the arrow of
//! a fill ([`super::chart`]) in the object's colour, its tip just off its point, and grows with the
//! object's width.
//!
//! The pointer is read by [`interact`], which the chart calls before it moves its viewport. It finds
//! what the pointer is on from the previous frame's [`Projection`] ([`record`] stores it at the end of
//! a frame), carries the gestures of the layer ([`Gesture`]) and says what the chart must leave
//! alone ([`Claim`]): while the pointer draws, drags an object or a handle, or has a tool picked, the
//! chart does not pan, zoom, reset on a double click or put a right click's price into the order
//! form. Over empty parts of the chart, with no tool, nothing is claimed.
//!
//! Where the pointer is on an object ([`hit_test`]): within [`TOL`] pixels of a line, of the edge of
//! an unfilled rectangle, of a filled rectangle's area, or inside a text's or an arrow's box. The handles of the
//! selected object come first, then the objects over the candles from the one drawn last, then those
//! under them; locked objects are not picked at all.

use egui::{
    Align2, Color32, CursorIcon, FontId, Key, Modifiers, Painter, PointerButton, Pos2, Rect, Response, Shape, Stroke,
    StrokeKind, Ui, Vec2,
};
use kunlun_client::Price;

use crate::model::chart::DaysAxis;
use crate::model::chart_objects::{
    Anchor, ArrowDir, ChartObject, ChartObjects, DrawTool, Geometry, Gesture, LineStyle, ObjectEvent, ObjectId,
    ObjectStyle, Projection, TextAlign, MAX_WIDTH, SKETCH_ID,
};
use crate::model::input::cna_price;
use crate::theme;

use super::chart::{arrow_parts, arrow_shapes, arrow_tip, value};

/// Length of a dash and of the gap after it, in pixels.
const DASH: (f32, f32) = (8.0, 5.0);
/// Distance between the dots of a dotted line, in pixels.
const DOT_SPACING: f32 = 5.0;
/// Side of a handle of the selected object, in pixels.
const HANDLE: f32 = 7.0;
/// Space between a text and its box, in pixels.
const TEXT_BOX_PAD: f32 = 3.0;
/// Height of the letters of an object's label.
const LABEL_SIZE: f32 = 12.0;
/// Width of the triangle that marks a price outside the plot.
const ARROW_W: f32 = 12.0;
/// Distance in pixels from a line within which the pointer is on it.
const TOL: f32 = 5.0;
/// Side of the square around a handle within which the pointer is on it.
const HANDLE_HIT: f32 = HANDLE + 4.0;
/// Space around a text's or an arrow's box within which the pointer is on it, in pixels.
const TEXT_HIT_PAD: f32 = 4.0;
/// Space between a selected arrow and the frame around it, in pixels.
const ARROW_FRAME_PAD: f32 = 4.0;
/// How far in pixels the pointer must move from where the button went down for a drag.
const DRAG_PX: f32 = 3.0;

/// Which of the two drawing layers under the lines of the chart an object belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Layer {
    /// Under the candles
    Background,
    /// Over the candles and the fills
    Foreground,
}

impl Layer {
    fn holds(self, object: &ChartObject) -> bool {
        (self == Self::Background) == object.style.background
    }
}

/// What the objects are placed against in one frame of the chart.
pub(crate) struct Frame<'a> {
    /// The plot
    pub plot: Rect,
    /// The time axis of the shown days
    pub axis: &'a DaysAxis,
    /// Axis position at the plot's left edge
    pub from: f64,
    /// Pixels per axis minute
    pub px_per_minute: f64,
    /// The height of a price
    pub y_of: &'a dyn Fn(f64) -> f32,
}

impl Frame<'_> {
    /// The x of `time_us`; `None` for a time before the axis.
    fn x_at(&self, time_us: i64) -> Option<f32> {
        let pos = self.axis.position_at(time_us).pos()?;
        Some(self.plot.left() + ((pos - self.from) * self.px_per_minute) as f32)
    }

    /// The point `anchor` is drawn at; `None` for a time before the axis.
    fn point(&self, anchor: &Anchor) -> Option<Pos2> {
        Some(Pos2::new(self.x_at(anchor.time_us)?, (self.y_of)(value(anchor.price))))
    }

    /// Whether `x` lies on the plot's width.
    fn on_x(&self, x: f32) -> bool {
        x >= self.plot.left() - 0.5 && x <= self.plot.right() + 0.5
    }
}

/// Where an object lies on the screen.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Spot {
    /// A horizontal line at this height
    HLine(f32),
    /// A vertical line at this x
    VLine(f32),
    /// A line through two points
    Line(Pos2, Pos2),
    /// A rectangle
    Rect(Rect),
    /// A text's anchor
    Text(Pos2),
    /// The point an arrow points at, and which way it points
    Arrow(Pos2, ArrowDir),
}

/// Where `geometry` lies in `frame`; `None` when a time of it is before the axis.
fn resolve(frame: &Frame, geometry: &Geometry) -> Option<Spot> {
    Some(match geometry {
        Geometry::HLine { price } => Spot::HLine((frame.y_of)(value(*price))),
        Geometry::VLine { time_us } => Spot::VLine(frame.x_at(*time_us)?),
        Geometry::Trend { a, b, .. } => Spot::Line(frame.point(a)?, frame.point(b)?),
        Geometry::Rect { a, b } => Spot::Rect(Rect::from_two_pos(frame.point(a)?, frame.point(b)?)),
        Geometry::Text { at, .. } => Spot::Text(frame.point(at)?),
        Geometry::Arrow { at, dir } => Spot::Arrow(frame.point(at)?, *dir),
    })
}

/// How many times as large as a fill's the arrow of an object is: as large at width 1, half of that
/// more for every step.
fn arrow_scale(style: &ObjectStyle) -> f32 {
    (f32::from(style.width.clamp(1, MAX_WIDTH)) + 1.0) / 2.0
}

/// The box of the arrow of an object of `style` that points at `at` in `dir`.
fn arrow_box(at: Pos2, dir: ArrowDir, style: &ObjectStyle) -> Rect {
    let parts = arrow_parts(arrow_tip(at, dir), dir, arrow_scale(style));
    Rect::from_points(&parts.concat())
}

/// The colour of an object's lines and text.
fn color_of(style: &ObjectStyle) -> Color32 {
    let [r, g, b, a] = style.rgba;
    Color32::from_rgba_unmultiplied(r, g, b, a)
}

/// The colour of a rectangle's fill: the object's colour at the fill's own opacity.
fn fill_of(style: &ObjectStyle) -> Color32 {
    let [r, g, b, _] = style.rgba;
    Color32::from_rgba_unmultiplied(r, g, b, style.fill_alpha)
}

/// Black or white, whichever reads better on `fill`.
fn readable_on(fill: Color32) -> Color32 {
    let luma = 0.299 * f32::from(fill.r()) + 0.587 * f32::from(fill.g()) + 0.114 * f32::from(fill.b());
    if luma > 150.0 {
        Color32::BLACK
    } else {
        theme::ORDER_LABEL_TEXT
    }
}

/// The shapes of a line through `points` in the object's colour, width and line style.
fn line_shapes(points: &[Pos2], style: &ObjectStyle) -> Vec<Shape> {
    let width = f32::from(style.width.clamp(1, MAX_WIDTH));
    let stroke = Stroke::new(width, color_of(style));
    match style.line {
        LineStyle::Solid => match points {
            [p, q] => vec![Shape::line_segment([*p, *q], stroke)],
            _ => vec![Shape::line(points.to_vec(), stroke)],
        },
        LineStyle::Dashed => Shape::dashed_line(points, stroke, DASH.0, DASH.1),
        LineStyle::Dotted => Shape::dotted_line(points, color_of(style), DOT_SPACING, (width / 2.0).max(0.5)),
    }
}

/// The ends of the line through `p` and `q` carried on to the plot's edge on the left of its left
/// point with `left` and on the right of its right point with `right`. A line with both points at
/// one x has no left and right, so it is not carried on.
fn carried_on(plot: Rect, (p, q): (Pos2, Pos2), (left, right): (bool, bool)) -> (Pos2, Pos2) {
    let (l, r) = if p.x <= q.x { (p, q) } else { (q, p) };
    if l.x == r.x {
        return (p, q);
    }
    let slope = (r.y - l.y) / (r.x - l.x);
    let at = |x: f32| Pos2::new(x, l.y + slope * (x - l.x));
    let l = if left && l.x > plot.left() - 1.0 {
        at(plot.left() - 1.0)
    } else {
        l
    };
    let r = if right && r.x < plot.right() + 1.0 {
        at(plot.right() + 1.0)
    } else {
        r
    };
    (l, r)
}

/// The objects the chart of `symbol` draws: those of the layer, and while no screenshot is taken
/// also the host's draft in the place of the object it edits.
pub(crate) fn shown<'a>(layer: &'a ChartObjects, symbol: Option<&str>, screenshot: bool) -> Vec<&'a ChartObject> {
    match symbol {
        Some(symbol) if screenshot => layer.objects().iter().filter(|o| o.symbol == symbol).collect(),
        Some(symbol) => layer.drawn(symbol),
        None => Vec::new(),
    }
}

/// Draws the objects of `layer` into `on_plot`, the painter clipped to the plot, in the order given.
pub(crate) fn draw_layer(on_plot: &Painter, frame: &Frame, objects: &[&ChartObject], layer: Layer) {
    for object in objects.iter().filter(|o| layer.holds(o)) {
        draw_object(on_plot, frame, object);
    }
}

/// Draws `object` into `on_plot`.
fn draw_object(on_plot: &Painter, frame: &Frame, object: &ChartObject) {
    let (plot, style) = (frame.plot, &object.style);
    let Some(spot) = resolve(frame, &object.geometry) else {
        return;
    };
    match (spot, &object.geometry) {
        (Spot::HLine(y), _) => {
            if y >= plot.top() && y <= plot.bottom() {
                let ends = [Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)];
                on_plot.extend(line_shapes(&ends, style));
            }
        }
        (Spot::VLine(x), _) => {
            if frame.on_x(x) {
                let ends = [Pos2::new(x, plot.top()), Pos2::new(x, plot.bottom())];
                on_plot.extend(line_shapes(&ends, style));
            }
        }
        (
            Spot::Line(p, q),
            Geometry::Trend {
                ray_left, ray_right, ..
            },
        ) => {
            let (p, q) = carried_on(plot, (p, q), (*ray_left, *ray_right));
            on_plot.extend(line_shapes(&[p, q], style));
        }
        (Spot::Rect(r), _) => draw_rect(on_plot, r, style, plot),
        (
            Spot::Text(at),
            Geometry::Text {
                text,
                size,
                align,
                boxed,
                ..
            },
        ) => {
            draw_text(on_plot, at, (text, *size, *align, *boxed), style);
        }
        (Spot::Arrow(at, dir), _) => {
            let halo = on_plot.ctx().style().visuals.panel_fill;
            let shape = (dir, arrow_scale(style));
            on_plot.extend(arrow_shapes(arrow_tip(at, dir), shape, color_of(style), halo));
        }
        _ => {}
    }
}

/// Draws a rectangle: its fill when the style has one and the rectangle has an area, then its
/// outline; a rectangle without width or height is a line, and one without both draws nothing.
fn draw_rect(on_plot: &Painter, rect: Rect, style: &ObjectStyle, plot: Rect) {
    if !rect.intersects(plot) {
        return;
    }
    if style.fill && rect.width() > 0.0 && rect.height() > 0.0 {
        on_plot.add(Shape::rect_filled(rect, 0.0, fill_of(style)));
    }
    let outline = match (rect.width() > 0.0, rect.height() > 0.0) {
        (true, true) => vec![
            rect.left_top(),
            rect.right_top(),
            rect.right_bottom(),
            rect.left_bottom(),
            rect.left_top(),
        ],
        (false, true) | (true, false) => vec![rect.min, rect.max],
        (false, false) => return,
    };
    on_plot.extend(line_shapes(&outline, style));
}

/// Lays `text` out and places it by `align` against `at`: the galley and the rectangle it fills.
fn laid_out(
    painter: &Painter,
    at: Pos2,
    (text, size, align): (&str, u8, TextAlign),
    color: Color32,
) -> (std::sync::Arc<egui::Galley>, Rect) {
    let galley = painter.layout(
        text.to_string(),
        FontId::proportional(f32::from(size)),
        color,
        f32::INFINITY,
    );
    let rect = align_of(align).anchor_size(at, galley.size());
    (galley, rect)
}

/// Draws a text, lines separated by `\n`, with its `align` point on `at` and, boxed, a box around.
fn draw_text(
    on_plot: &Painter,
    at: Pos2,
    (text, size, align, boxed): (&str, u8, TextAlign, bool),
    style: &ObjectStyle,
) {
    if text.is_empty() {
        return;
    }
    let color = color_of(style);
    let (galley, rect) = laid_out(on_plot, at, (text, size, align), color);
    if boxed {
        let frame = rect.expand(TEXT_BOX_PAD);
        on_plot.add(Shape::rect_filled(frame, 2.0, theme::CROSSHAIR_BG));
        on_plot.add(Shape::rect_stroke(
            frame,
            2.0,
            Stroke::new(1.0_f32, color),
            StrokeKind::Inside,
        ));
    }
    on_plot.add(Shape::galley(rect.min, galley, color));
}

/// The point of a text's box that lies on its anchor.
fn align_of(align: TextAlign) -> Align2 {
    match align {
        TextAlign::TopLeft => Align2::LEFT_TOP,
        TextAlign::Top => Align2::CENTER_TOP,
        TextAlign::TopRight => Align2::RIGHT_TOP,
        TextAlign::Left => Align2::LEFT_CENTER,
        TextAlign::Center => Align2::CENTER_CENTER,
        TextAlign::Right => Align2::RIGHT_CENTER,
        TextAlign::BottomLeft => Align2::LEFT_BOTTOM,
        TextAlign::Bottom => Align2::CENTER_BOTTOM,
        TextAlign::BottomRight => Align2::RIGHT_BOTTOM,
    }
}

/// Draws what lies over the lines of the chart for every object: its label, the price box of a
/// horizontal line on the price axis, the price and triangle of a horizontal line outside the plot
/// at the plot's top or bottom edge, and the handles of the object `selected`. `painter` is the
/// chart's, `on_plot` is clipped to the plot.
pub(crate) fn draw_overlay(
    (painter, on_plot): (&Painter, &Painter),
    frame: &Frame,
    objects: &[&ChartObject],
    selected: Option<ObjectId>,
) {
    let mut placed: Vec<Rect> = Vec::new();
    for object in objects {
        let Some(spot) = resolve(frame, &object.geometry) else {
            continue;
        };
        draw_label(on_plot, frame, object, spot);
        if let (Spot::HLine(y), Geometry::HLine { price }) = (spot, &object.geometry) {
            draw_price(painter, frame, (object, *price, y), &mut placed);
        }
    }
    for object in objects.iter().filter(|o| Some(o.id) == selected && o.selectable) {
        if let Some(spot) = resolve(frame, &object.geometry) {
            draw_selection(on_plot, frame, object, spot);
        }
    }
}

/// Where the handles of a shape are: the two ends of a line, the four corners of a rectangle
/// (upper left, upper right, lower right, lower left); the others have none.
fn handles(spot: Spot) -> Vec<Pos2> {
    match spot {
        Spot::Line(p, q) => vec![p, q],
        Spot::Rect(r) => vec![r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom()],
        _ => Vec::new(),
    }
}

/// Draws the square of a handle or mark at `at`.
fn draw_mark(on_plot: &Painter, at: Pos2, color: Color32) {
    let square = Rect::from_center_size(at, Vec2::splat(HANDLE));
    on_plot.add(Shape::rect_filled(square, 0.0, theme::CROSSHAIR_TEXT));
    on_plot.add(Shape::rect_stroke(
        square,
        0.0,
        Stroke::new(1.0_f32, color),
        StrokeKind::Inside,
    ));
}

/// Draws that `object` is selected: the handles of a line or a rectangle; two squares a quarter
/// and three quarters along a horizontal or a vertical line, which the pointer drags by its body;
/// a frame with a square at each corner around a text, and a bare frame around an arrow, which
/// squares would cover.
fn draw_selection(on_plot: &Painter, frame: &Frame, object: &ChartObject, spot: Spot) {
    let (plot, color) = (frame.plot, color_of(&object.style));
    let marks = match (spot, &object.geometry) {
        (Spot::HLine(y), _) if y >= plot.top() && y <= plot.bottom() => vec![
            Pos2::new(plot.left() + plot.width() * 0.25, y),
            Pos2::new(plot.left() + plot.width() * 0.75, y),
        ],
        (Spot::VLine(x), _) if frame.on_x(x) => vec![
            Pos2::new(x, plot.top() + plot.height() * 0.25),
            Pos2::new(x, plot.top() + plot.height() * 0.75),
        ],
        (Spot::Text(at), Geometry::Text { text, size, align, .. }) if !text.is_empty() => {
            let (_, rect) = laid_out(on_plot, at, (text, *size, *align), color);
            let frame = rect.expand(TEXT_BOX_PAD);
            on_plot.add(Shape::rect_stroke(
                frame,
                0.0,
                Stroke::new(1.0_f32, color),
                StrokeKind::Inside,
            ));
            vec![
                frame.left_top(),
                frame.right_top(),
                frame.right_bottom(),
                frame.left_bottom(),
            ]
        }
        (Spot::Arrow(at, dir), _) => {
            on_plot.add(Shape::rect_stroke(
                arrow_box(at, dir, &object.style).expand(ARROW_FRAME_PAD),
                0.0,
                Stroke::new(1.0_f32, color),
                StrokeKind::Inside,
            ));
            return;
        }
        (spot, _) => handles(spot),
    };
    for at in marks {
        draw_mark(on_plot, at, color);
    }
}

/// Draws the label of `object` beside its line (at the line's right end) or its arrow (at its right),
/// or in its rectangle's upper left corner.
fn draw_label(on_plot: &Painter, frame: &Frame, object: &ChartObject, spot: Spot) {
    let Some(label) = object.label.as_deref().filter(|l| !l.is_empty()) else {
        return;
    };
    let plot = frame.plot;
    let (at, align) = match spot {
        Spot::HLine(y) if y >= plot.top() && y <= plot.bottom() => {
            (Pos2::new(plot.right() - 4.0, y - 2.0), Align2::RIGHT_BOTTOM)
        }
        Spot::VLine(x) if frame.on_x(x) => (Pos2::new(x + 3.0, plot.top() + 2.0), Align2::LEFT_TOP),
        Spot::Line(p, q) => {
            let right = if p.x >= q.x { p } else { q };
            (right + Vec2::new(4.0, -2.0), Align2::LEFT_BOTTOM)
        }
        Spot::Rect(r) => (r.left_top() + Vec2::new(3.0, 2.0), Align2::LEFT_TOP),
        Spot::Arrow(at, dir) => {
            let arrow = arrow_box(at, dir, &object.style);
            (arrow.right_center() + Vec2::new(4.0, 0.0), Align2::LEFT_CENTER)
        }
        _ => return,
    };
    on_plot.text(
        at,
        align,
        label,
        FontId::proportional(LABEL_SIZE),
        color_of(&object.style),
    );
}

/// Draws the price of a horizontal line: a box on the price axis at its height while it lies on the
/// plot and the object asks for it, otherwise at the plot's top or bottom edge, at its right end, a
/// box with a triangle that points towards the line. A box that would cover one already placed
/// moves left of it.
fn draw_price(
    painter: &Painter,
    frame: &Frame,
    (object, price, y): (&ChartObject, Price, f32),
    placed: &mut Vec<Rect>,
) {
    let plot = frame.plot;
    let above = y < plot.top();
    let off = above || y > plot.bottom();
    if !off && !object.show_price {
        return;
    }
    let fill = Color32::from_rgb(object.style.rgba[0], object.style.rgba[1], object.style.rgba[2]);
    let text = readable_on(fill);
    let galley = painter.layout_no_wrap(cna_price(price).to_string(), FontId::monospace(11.0), text);
    let pad = Vec2::new(4.0, 2.0);
    let arrow = if off { ARROW_W } else { 0.0 };
    let size = galley.size() + 2.0 * pad + Vec2::new(arrow, 0.0);
    let mut r = if off {
        let top = if above { plot.top() } else { plot.bottom() - size.y };
        Rect::from_min_size(Pos2::new(plot.right() - 4.0 - size.x, top), size)
    } else {
        Rect::from_min_size(Pos2::new(plot.right() + 2.0, y - size.y / 2.0), size)
    };
    if off {
        // Each move puts the box left of one it covered, so this ends.
        while let Some(left) = placed
            .iter()
            .filter(|p| p.intersects(r))
            .map(|p| p.left())
            .reduce(f32::min)
        {
            r = r.translate(Vec2::new(left - 4.0 - r.right(), 0.0));
        }
        placed.push(r);
    }
    painter.rect_filled(r, 2.0, fill);
    painter.galley(r.min + pad + Vec2::new(arrow, 0.0), galley, text);
    if off {
        let c = Pos2::new(r.left() + pad.x + 4.0, r.center().y);
        let points = if above {
            vec![
                Pos2::new(c.x, c.y - 4.0),
                Pos2::new(c.x + 4.0, c.y + 3.0),
                Pos2::new(c.x - 4.0, c.y + 3.0),
            ]
        } else {
            vec![
                Pos2::new(c.x - 4.0, c.y - 3.0),
                Pos2::new(c.x + 4.0, c.y - 3.0),
                Pos2::new(c.x, c.y + 4.0),
            ]
        };
        painter.add(Shape::convex_polygon(points, text, Stroke::NONE));
    }
}

/// What the pointer is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Hit {
    /// A handle of the selected object, by its number ([`Geometry::reshaped`])
    Handle {
        /// The object
        id: ObjectId,
        /// The handle
        index: usize,
    },
    /// The body of an object
    Body(ObjectId),
}

impl Hit {
    /// The object that was hit.
    fn id(self) -> ObjectId {
        match self {
            Self::Handle { id, .. } | Self::Body(id) => id,
        }
    }
}

/// The distance from `m` to the segment from `p` to `q`.
fn distance_to_segment(m: Pos2, p: Pos2, q: Pos2) -> f32 {
    let line = q - p;
    let length_sq = line.length_sq();
    let t = if length_sq > 0.0 {
        ((m - p).dot(line) / length_sq).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (m - (p + line * t)).length()
}

/// The distance from `m` to the rectangle's area: 0 inside it.
fn distance_outside(r: Rect, m: Pos2) -> f32 {
    let dx = (r.left() - m.x).max(0.0).max(m.x - r.right());
    let dy = (r.top() - m.y).max(0.0).max(m.y - r.bottom());
    dx.hypot(dy)
}

/// The distance from `m` to the outline of the rectangle, inside or outside.
fn distance_to_outline(r: Rect, m: Pos2) -> f32 {
    if r.contains(m) {
        (m.x - r.left())
            .min(r.right() - m.x)
            .min(m.y - r.top())
            .min(r.bottom() - m.y)
    } else {
        distance_outside(r, m)
    }
}

/// Whether the pointer at `pos` is on the body of `object`. `text_size` measures a text object's
/// words.
fn on_body(frame: &Frame, object: &ChartObject, pos: Pos2, text_size: &dyn Fn(&ChartObject) -> Vec2) -> bool {
    let Some(spot) = resolve(frame, &object.geometry) else {
        return false;
    };
    let plot = frame.plot;
    match (spot, &object.geometry) {
        (Spot::HLine(y), _) => y >= plot.top() && y <= plot.bottom() && (pos.y - y).abs() <= TOL && frame.on_x(pos.x),
        (Spot::VLine(x), _) => {
            frame.on_x(x) && (pos.x - x).abs() <= TOL && pos.y >= plot.top() && pos.y <= plot.bottom()
        }
        (
            Spot::Line(p, q),
            Geometry::Trend {
                ray_left, ray_right, ..
            },
        ) => {
            let (p, q) = carried_on(plot, (p, q), (*ray_left, *ray_right));
            distance_to_segment(pos, p, q) <= TOL
        }
        (Spot::Rect(r), _) if object.style.fill => distance_outside(r, pos) <= TOL,
        (Spot::Rect(r), _) => distance_to_outline(r, pos) <= TOL,
        (Spot::Text(at), Geometry::Text { align, .. }) => align_of(*align)
            .anchor_size(at, text_size(object))
            .expand(TEXT_HIT_PAD)
            .contains(pos),
        (Spot::Arrow(at, dir), _) => arrow_box(at, dir, &object.style).expand(TEXT_HIT_PAD).contains(pos),
        _ => false,
    }
}

/// What the pointer at `pos` is on among `objects` (the stored objects of the shown symbol, in the
/// order they are drawn): a handle of the `selected` object first, then bodies, those over the
/// candles before those under them and the last drawn first. Locked objects are not hit.
pub(crate) fn hit_test(
    frame: &Frame,
    objects: &[&ChartObject],
    selected: Option<ObjectId>,
    pos: Pos2,
    text_size: &dyn Fn(&ChartObject) -> Vec2,
) -> Option<Hit> {
    let chosen = objects.iter().find(|o| Some(o.id) == selected && o.selectable);
    if let Some(object) = chosen {
        let spot = resolve(frame, &object.geometry);
        for (index, at) in spot.map(handles).unwrap_or_default().into_iter().enumerate() {
            if Rect::from_center_size(at, Vec2::splat(HANDLE_HIT)).contains(pos) {
                return Some(Hit::Handle { id: object.id, index });
            }
        }
    }
    [false, true].into_iter().find_map(|under| {
        objects
            .iter()
            .rev()
            .filter(|o| o.selectable && o.style.background == under)
            .find(|o| on_body(frame, o, pos, text_size))
            .map(|o| Hit::Body(o.id))
    })
}

/// What the chart must leave to the layer this frame.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct Claim {
    /// The pointer's buttons: no panning by a drag, no reset by a double click
    pub pointer: bool,
    /// The wheel and a pinch: no zooming
    pub wheel: bool,
    /// A right click: no price into the order form
    pub secondary: bool,
    /// The look of the pointer over the chart
    pub cursor: Option<CursorIcon>,
}

/// What the pointer did in a frame on the chart's plot, as the layer needs it.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct Pointer {
    /// Where the pointer is, if it is in the window
    pub pos: Option<Pos2>,
    /// Where the button went down, while a button is down
    pub press_pos: Option<Pos2>,
    /// The pointer is over the plot with nothing above it
    pub hovered: bool,
    /// The left button went down on the plot this frame
    pub press: bool,
    /// The left button is down
    pub down: bool,
    /// The left button went up this frame
    pub release: bool,
    /// The left button clicked the plot (down and up without a drag)
    pub click: bool,
    /// The click was the second of a double click
    pub double: bool,
    /// The right button went down on the plot this frame
    pub secondary_press: bool,
    /// The right button went up this frame
    pub secondary_release: bool,
    /// The right button clicked the plot
    pub secondary_click: bool,
    /// Escape was pressed and the layer may use it
    pub escape: bool,
}

/// Whether `tool` takes two points.
fn two_points(tool: DrawTool) -> bool {
    matches!(tool, DrawTool::Rect | DrawTool::FilledRect | DrawTool::Trend)
}

/// The draft of an object a tool makes, in the colour `pen` or the tool's own.
fn sketch_of(symbol: &str, (tool, pen): (DrawTool, Option<[u8; 3]>), geometry: Geometry) -> ChartObject {
    ChartObject {
        id: SKETCH_ID,
        symbol: symbol.to_string(),
        show_price: matches!(geometry, Geometry::HLine { .. }),
        geometry,
        style: new_style(tool, pen),
        label: None,
        selectable: false,
    }
}

/// How far the pointer is from `from`.
fn moved_from(from: (f32, f32), to: Pos2) -> f32 {
    (to - Pos2::new(from.0, from.1)).length()
}

/// Gives up the gesture in hand: the draft goes, and a tool that was drawing is let go of.
fn cancel(layer: &mut ChartObjects) {
    let drawing = matches!(
        layer.gesture(),
        Gesture::Creating { .. } | Gesture::WaitingSecond { .. }
    );
    layer.set_gesture(Gesture::Idle);
    layer.set_sketch(None);
    if drawing {
        layer.set_tool(None);
        layer.emit(ObjectEvent::ToolDone);
    }
}

/// What the pointer at `pos` is on, among the stored objects of `symbol`.
fn hit_at(
    layer: &ChartObjects,
    projection: &Projection,
    pos: Pos2,
    text_size: &dyn Fn(&ChartObject) -> Vec2,
) -> Option<Hit> {
    let y_of = |v: f64| {
        projection.plot[3]
            - ((v - projection.lo) / (projection.hi - projection.lo)) as f32 * (projection.plot[3] - projection.plot[1])
    };
    let frame = Frame {
        plot: Rect::from_min_max(
            Pos2::new(projection.plot[0], projection.plot[1]),
            Pos2::new(projection.plot[2], projection.plot[3]),
        ),
        axis: &projection.axis,
        from: projection.from,
        px_per_minute: projection.px_per_minute,
        y_of: &y_of,
    };
    let objects: Vec<&ChartObject> = layer.of(&projection.symbol).collect();
    hit_test(&frame, &objects, layer.selected(), pos, text_size)
}

/// The look of the pointer over the chart for what it is on.
fn cursor_for(hit: Hit, layer: &ChartObjects) -> CursorIcon {
    match hit {
        Hit::Body(_) => CursorIcon::Grab,
        Hit::Handle { id, index } => match layer.get(id).map(|o| &o.geometry) {
            Some(Geometry::Rect { .. }) if index % 2 == 0 => CursorIcon::ResizeNwSe,
            Some(Geometry::Rect { .. }) => CursorIcon::ResizeNeSw,
            _ => CursorIcon::Crosshair,
        },
    }
}

/// Moves the gestures of `layer` on by one frame of the pointer and says what the chart must leave
/// to it. `projection` is where the chart was drawn in the last frame, of the symbol the pointer is
/// on; `text_size` measures a text object's words.
pub(crate) fn step(
    layer: &mut ChartObjects,
    projection: &Projection,
    input: &Pointer,
    text_size: &dyn Fn(&ChartObject) -> Vec2,
) -> Claim {
    let symbol = projection.symbol.clone();
    let tool = layer.tool();
    let before = layer.gesture().clone();
    let plot = Rect::from_min_max(
        Pos2::new(projection.plot[0], projection.plot[1]),
        Pos2::new(projection.plot[2], projection.plot[3]),
    );
    if input.escape && before != Gesture::Idle {
        cancel(layer);
        return Claim {
            pointer: true,
            wheel: true,
            ..Claim::default()
        };
    }
    // The right button: whether it went down on something of the layer decides, from the press to
    // the click, whether the chart and the host leave the click to it.
    if input.secondary_press {
        let target = match (tool, input.pos) {
            (Some(_), _) => Some(None),
            (None, Some(pos)) => hit_at(layer, projection, pos, text_size).map(|h| Some(h.id())),
            (None, None) => None,
        };
        layer.set_secondary_press(target);
        layer.set_claimed_secondary(target.is_some());
    }
    if input.secondary_click {
        if let (Some(Some(id)), Some(pos)) = (layer.secondary_press(), input.pos) {
            if layer.selected() != Some(id) {
                layer.select(Some(id));
                layer.emit(ObjectEvent::Selected(Some(id)));
            }
            layer.emit(ObjectEvent::ContextMenu { id, at: (pos.x, pos.y) });
        }
    }
    if input.secondary_release {
        layer.set_secondary_press(None);
    }

    let mut gesture = before.clone();
    let mut hit_object = false;
    if input.press {
        let at = input.press_pos.or(input.pos);
        match (&gesture, tool, at) {
            (Gesture::Idle, Some(tool), Some(at)) => {
                if let Some(a) = projection.anchor_at((at.x, at.y)) {
                    gesture = Gesture::Creating {
                        tool,
                        a,
                        press: (at.x, at.y),
                        moved: false,
                    };
                }
            }
            (Gesture::WaitingSecond { tool, a, .. }, _, _) => {
                gesture = Gesture::WaitingSecond {
                    tool: *tool,
                    a: *a,
                    down: true,
                };
            }
            (Gesture::Idle, None, Some(at)) => match hit_at(layer, projection, at, text_size) {
                Some(Hit::Handle { id, index }) => {
                    if let Some(object) = layer.get(id) {
                        hit_object = true;
                        gesture = Gesture::Reshaping {
                            id,
                            handle: index,
                            start: object.geometry.clone(),
                            moved: false,
                        };
                    }
                }
                Some(Hit::Body(id)) => {
                    if let Some(object) = layer.get(id) {
                        hit_object = true;
                        gesture = Gesture::Moving {
                            id,
                            press: (at.x, at.y),
                            start: object.geometry.clone(),
                            moved: false,
                        };
                        if layer.selected() != Some(id) {
                            layer.select(Some(id));
                            layer.emit(ObjectEvent::Selected(Some(id)));
                        }
                    }
                }
                None => {}
            },
            _ => {}
        }
    }
    // A button that went up unseen ends the gesture it held.
    let held = matches!(
        gesture,
        Gesture::Creating { .. }
            | Gesture::Moving { .. }
            | Gesture::Reshaping { .. }
            | Gesture::WaitingSecond { down: true, .. }
    );
    if held && !input.down && !input.release {
        cancel(layer);
        gesture = Gesture::Idle;
    }
    if gesture != Gesture::Idle {
        gesture = advance(layer, projection, &symbol, plot, gesture, input);
    }
    if input.click && before == Gesture::Idle && !hit_object && tool.is_none() && layer.selected().is_some() {
        layer.select(None);
        layer.emit(ObjectEvent::Selected(None));
    }
    layer.set_gesture(gesture.clone());

    let active = gesture != Gesture::Idle;
    let mut claim = Claim {
        pointer: tool.is_some() || before != Gesture::Idle || active,
        wheel: before != Gesture::Idle || active,
        secondary: false,
        cursor: None,
    };
    claim.cursor = match (&gesture, layer.tool()) {
        (Gesture::Moving { moved: true, .. }, _) => Some(CursorIcon::Grabbing),
        (Gesture::Reshaping { id, handle, .. }, _) => Some(cursor_for(
            Hit::Handle {
                id: *id,
                index: *handle,
            },
            layer,
        )),
        (Gesture::Idle, None) if input.hovered && input.pos.is_some() && !input.down => input
            .pos
            .and_then(|p| hit_at(layer, projection, p, text_size))
            .map(|hit| cursor_for(hit, layer)),
        (Gesture::Idle, None) => None,
        (Gesture::Moving { .. }, _) => Some(CursorIcon::Grab),
        _ => Some(CursorIcon::Crosshair),
    };
    claim
}

/// Carries the running gesture over one frame of the pointer: updates its draft and ends it when the
/// button goes up. Returns the gesture that goes on.
fn advance(
    layer: &mut ChartObjects,
    projection: &Projection,
    symbol: &str,
    plot: Rect,
    gesture: Gesture,
    input: &Pointer,
) -> Gesture {
    let Some(pos) = input.pos else {
        return gesture;
    };
    let pen = layer.pen();
    match gesture {
        Gesture::Idle => Gesture::Idle,
        Gesture::Creating { tool, a, press, moved } => {
            let moved = moved || moved_from(press, pos) > DRAG_PX;
            let here = projection.anchor_at((pos.x, pos.y));
            if !two_points(tool) && !input.release {
                return Gesture::Creating { tool, a, press, moved };
            }
            if input.release {
                if !two_points(tool) {
                    return finish_created(layer, symbol, tool, Geometry::of_tool(tool, here.unwrap_or(a), a));
                }
                return match here.filter(|b| moved && *b != a) {
                    Some(b) => finish_created(layer, symbol, tool, Geometry::of_tool(tool, a, b)),
                    None => {
                        layer.set_sketch(None);
                        Gesture::WaitingSecond { tool, a, down: false }
                    }
                };
            }
            if let (true, Some(b)) = (moved, here) {
                layer.set_sketch(Some(sketch_of(symbol, (tool, pen), Geometry::of_tool(tool, a, b))));
            }
            Gesture::Creating { tool, a, press, moved }
        }
        Gesture::WaitingSecond { tool, a, down } => {
            let here = projection.anchor_at((pos.x, pos.y));
            if input.release && down {
                if let Some(b) = here {
                    return finish_created(layer, symbol, tool, Geometry::of_tool(tool, a, b));
                }
            }
            if let Some(b) = here {
                layer.set_sketch(Some(sketch_of(symbol, (tool, pen), Geometry::of_tool(tool, a, b))));
            }
            Gesture::WaitingSecond {
                tool,
                a,
                down: down && !input.release,
            }
        }
        Gesture::Moving {
            id,
            press,
            start,
            moved,
        } => {
            let Some(object) = layer.get(id).cloned() else {
                layer.set_sketch(None);
                return Gesture::Idle;
            };
            let moved = moved || moved_from(press, pos) > DRAG_PX;
            let kept = Pos2::new(
                pos.x.clamp(plot.left(), plot.right()),
                pos.y.clamp(plot.top(), plot.bottom()),
            );
            let mut now = start.clone();
            if moved {
                now = start.translated(
                    projection.slots_of(kept.x - press.0),
                    projection.value_of(kept.y - press.1),
                );
                layer.set_sketch(Some(ChartObject {
                    geometry: now.clone(),
                    ..object
                }));
            }
            if input.release {
                if moved && now != start {
                    layer.emit(ObjectEvent::Changed { id, geometry: now });
                } else {
                    layer.set_sketch(None);
                    if input.double {
                        layer.emit(ObjectEvent::OpenProperties { id });
                    }
                }
                return Gesture::Idle;
            }
            Gesture::Moving {
                id,
                press,
                start,
                moved,
            }
        }
        Gesture::Reshaping {
            id,
            handle,
            start,
            moved,
        } => {
            let Some(object) = layer.get(id).cloned() else {
                layer.set_sketch(None);
                return Gesture::Idle;
            };
            let target = projection
                .anchor_at((pos.x, pos.y))
                .and_then(|to| start.reshaped(handle, to));
            let mut moved = moved;
            if let Some(geometry) = target.filter(|g| *g != start) {
                moved = true;
                layer.set_sketch(Some(ChartObject { geometry, ..object }));
            }
            if input.release {
                let result = layer
                    .sketch()
                    .map(|s| s.geometry.clone())
                    .filter(|g| moved && *g != start);
                match result {
                    Some(geometry) => layer.emit(ObjectEvent::Changed { id, geometry }),
                    None => layer.set_sketch(None),
                }
                return Gesture::Idle;
            }
            Gesture::Reshaping {
                id,
                handle,
                start,
                moved,
            }
        }
    }
}

/// Ends the drawing of a new object: the host is told, the draft stands in the object's place until
/// it has set the result, and the tool is let go of.
fn finish_created(layer: &mut ChartObjects, symbol: &str, tool: DrawTool, geometry: Geometry) -> Gesture {
    layer.emit(ObjectEvent::Created {
        tool,
        symbol: symbol.to_string(),
        geometry: geometry.clone(),
    });
    layer.set_sketch(Some(sketch_of(symbol, (tool, layer.pen()), geometry)));
    layer.set_tool(None);
    layer.emit(ObjectEvent::ToolDone);
    Gesture::Idle
}

/// Reads the pointer over the chart's `plot` (its `response`) and carries the layer's gestures on:
/// the chart calls it once a frame before it moves its viewport and leaves to the layer what the
/// returned [`Claim`] says. `symbol` is the symbol of the chart. Escape is taken, only while a gesture
/// is running and no text field has the keyboard, to give the gesture up.
pub(crate) fn interact(layer: &mut ChartObjects, ui: &Ui, response: &Response, symbol: Option<&str>) -> Claim {
    let secondary_active = ui.input(|i| {
        i.pointer.button_down(PointerButton::Secondary) || i.pointer.button_released(PointerButton::Secondary)
    });
    if !secondary_active {
        layer.set_claimed_secondary(false);
        layer.set_secondary_press(None);
    }
    if layer.is_empty() {
        return Claim::default();
    }
    let Some(symbol) = symbol else {
        return Claim::default();
    };
    let escape = layer.gesture() != &Gesture::Idle
        && !ui.ctx().wants_keyboard_input()
        && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
    let projection = layer.take_projection().filter(|p| p.symbol == symbol);
    let Some(projection) = projection else {
        if layer.gesture() != &Gesture::Idle {
            cancel(layer);
        }
        return Claim {
            pointer: layer.tool().is_some(),
            ..Claim::default()
        };
    };
    let hovered = response.hovered();
    let mut input = ui.input(|i| Pointer {
        pos: i.pointer.latest_pos(),
        press_pos: i.pointer.press_origin(),
        hovered,
        press: hovered && i.pointer.primary_pressed(),
        down: i.pointer.primary_down(),
        release: i.pointer.primary_released(),
        click: false,
        double: false,
        secondary_press: hovered && i.pointer.button_pressed(PointerButton::Secondary),
        secondary_release: i.pointer.button_released(PointerButton::Secondary),
        secondary_click: false,
        escape,
    });
    input.click = response.clicked();
    input.double = response.double_clicked();
    input.secondary_click = response.secondary_clicked();
    let painter = ui.painter();
    let text_size = |object: &ChartObject| match &object.geometry {
        Geometry::Text { text, size, .. } => painter
            .layout(
                text.clone(),
                FontId::proportional(f32::from(*size)),
                Color32::WHITE,
                f32::INFINITY,
            )
            .size(),
        _ => Vec2::ZERO,
    };
    let mut claim = step(layer, &projection, &input, &text_size);
    claim.secondary = layer.claimed_secondary() && input.secondary_click;
    layer.set_projection(Some(projection));
    claim
}

/// Stores where the chart drew its plot this frame for the next frame's pointer; with nothing in the
/// layer, or no symbol, nothing is kept.
pub(crate) fn record(layer: &mut ChartObjects, symbol: Option<&str>, frame: &Frame, (lo, hi): (f64, f64)) {
    let projection = match symbol {
        Some(symbol) if !layer.is_empty() => Some(Projection {
            symbol: symbol.to_string(),
            plot: [
                frame.plot.left(),
                frame.plot.top(),
                frame.plot.right(),
                frame.plot.bottom(),
            ],
            axis: frame.axis.clone(),
            from: frame.from,
            px_per_minute: frame.px_per_minute,
            lo,
            hi,
        }),
        _ => None,
    };
    layer.set_projection(projection);
}

/// How a new object made with `tool` looks when the player chose the colour `pen` for what they draw
/// next; without one, as [`default_style`] says.
pub fn new_style(tool: DrawTool, pen: Option<[u8; 3]>) -> ObjectStyle {
    let mut style = default_style(tool);
    if let Some([r, g, b]) = pen {
        style.rgba = [r, g, b, 255];
    }
    style
}

/// How a new object made with `tool` looks: grey lines and a white text, a blue trend line and a
/// blue filled rectangle at 20 % opacity under the candles. An arrow pointing up or down has the
/// colour of the arrow of a buy or a sell, one pointing sideways is white; nothing else is the red
/// of a buy.
pub fn default_style(tool: DrawTool) -> ObjectStyle {
    let (color, line) = match tool {
        DrawTool::HLine | DrawTool::Rect => (theme::HINT, LineStyle::Solid),
        DrawTool::VLine => (theme::HINT, LineStyle::Dashed),
        DrawTool::Trend | DrawTool::FilledRect => (theme::SELL, LineStyle::Solid),
        DrawTool::Text => (theme::CROSSHAIR_TEXT, LineStyle::Solid),
        DrawTool::Arrow(ArrowDir::Up) => (theme::BUY, LineStyle::Solid),
        DrawTool::Arrow(ArrowDir::Down) => (theme::SELL, LineStyle::Solid),
        DrawTool::Arrow(ArrowDir::Left | ArrowDir::Right) => (theme::CROSSHAIR_TEXT, LineStyle::Solid),
    };
    ObjectStyle {
        rgba: color.to_array(),
        width: 1,
        line,
        fill: tool == DrawTool::FilledRect,
        fill_alpha: 51,
        background: tool == DrawTool::FilledRect,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::chart::{day_number, TradingAxis};
    use chrono::NaiveDate;
    use kunlun_client::{market_local_to_utc, Market};

    /// UTC microseconds of `h:m` Shanghai time on `YYYYMMDD`.
    fn at(day: u32, h: u32, m: u32) -> i64 {
        let date = NaiveDate::from_ymd_opt((day / 10_000) as i32, (day / 100) % 100, day % 100).unwrap();
        market_local_to_utc(Market::CnA, date.and_hms_opt(h, m, 0).unwrap()).unwrap()
    }

    fn price(cents: i64) -> Price {
        Price::new(cents, 2).expect("a price")
    }

    fn anchor(day: u32, h: u32, m: u32, cents: i64) -> Anchor {
        Anchor {
            time_us: at(day, h, m),
            price: price(cents),
        }
    }

    fn style() -> ObjectStyle {
        ObjectStyle {
            rgba: [10, 20, 30, 255],
            width: 2,
            line: LineStyle::Solid,
            fill: false,
            fill_alpha: 80,
            background: false,
        }
    }

    fn object(geometry: Geometry, style: ObjectStyle) -> ChartObject {
        ChartObject {
            id: 1,
            symbol: "600519".into(),
            geometry,
            style,
            label: None,
            show_price: false,
            selectable: true,
        }
    }

    /// Two consecutive trading days on a plot 960 px wide that shows all 480 axis minutes
    /// (2 px per minute) and prices 100.00 to 200.00 over 400 px.
    const DAY: u32 = 20_261_102;
    const NEXT: u32 = 20_261_103;

    struct Rig {
        axis: DaysAxis,
        plot: Rect,
    }

    fn rig() -> Rig {
        Rig {
            axis: DaysAxis::new(vec![DAY, NEXT]),
            plot: Rect::from_min_max(Pos2::new(100.0, 50.0), Pos2::new(1060.0, 450.0)),
        }
    }

    /// The height of a price on the rig's plot.
    fn y_of(v: f64) -> f32 {
        450.0 - ((v - 100.0) / 100.0) as f32 * 400.0
    }

    impl Rig {
        fn frame(&self) -> Frame<'_> {
            Frame {
                plot: self.plot,
                axis: &self.axis,
                from: 0.0,
                px_per_minute: 2.0,
                y_of: &y_of,
            }
        }

        /// The x of the middle of a bar slot at axis minute `pos`.
        fn x(&self, pos: f64) -> f32 {
            100.0 + (pos * 2.0) as f32
        }
    }

    /// The shapes a drawing function adds in one frame, with nested ones flattened.
    fn shapes_of(draw: impl FnOnce(&Painter)) -> Vec<Shape> {
        fn flatten(shape: Shape, into: &mut Vec<Shape>) {
            match shape {
                Shape::Vec(v) => v.into_iter().for_each(|s| flatten(s, into)),
                s => into.push(s),
            }
        }
        let ctx = egui::Context::default();
        let screen = || egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 600.0))),
            ..Default::default()
        };
        // The App's fonts are in use from the second frame on.
        crate::fonts::install(&ctx);
        let _ = ctx.run(screen(), |_| {});
        let mut draw = Some(draw);
        let out = ctx.run(screen(), |ctx| {
            let layer = egui::LayerId::new(egui::Order::Foreground, egui::Id::new("objects"));
            if let Some(draw) = draw.take() {
                draw(&ctx.layer_painter(layer));
            }
        });
        let mut shapes = Vec::new();
        for clipped in out.shapes {
            flatten(clipped.shape, &mut shapes);
        }
        shapes
    }

    fn segments(shapes: &[Shape]) -> Vec<[Pos2; 2]> {
        shapes
            .iter()
            .filter_map(|s| match s {
                Shape::LineSegment { points, .. } => Some(*points),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_horizontal_line_crosses_the_plot_at_its_price_and_a_price_off_the_plot_has_none() {
        let rig = rig();
        let line = |cents| object(Geometry::HLine { price: price(cents) }, style());
        let drawn = |cents| {
            let (frame, line) = (rig.frame(), line(cents));
            shapes_of(|p| draw_layer(p, &frame, &[&line], Layer::Foreground))
        };
        let [seg] = segments(&drawn(15_000))[..] else {
            panic!("one segment")
        };
        assert_eq!(seg, [Pos2::new(100.0, 250.0), Pos2::new(1060.0, 250.0)]);
        assert!(drawn(25_000).is_empty() && drawn(5_000).is_empty());
        // The edges of the plot are on it.
        assert_eq!(segments(&drawn(20_000)).len(), 1);
        assert_eq!(segments(&drawn(10_000)).len(), 1);
    }

    #[test]
    fn a_vertical_line_stands_on_its_bar_and_one_outside_the_plot_has_none() {
        let rig = rig();
        let line = |time| object(Geometry::VLine { time_us: time }, style());
        let drawn = |time| {
            let (frame, line) = (rig.frame(), line(time));
            shapes_of(|p| draw_layer(p, &frame, &[&line], Layer::Foreground))
        };
        // The bar ending 09:35 of the first day has its middle at axis minute 2.5.
        let [seg] = segments(&drawn(at(DAY, 9, 35)))[..] else {
            panic!("one segment")
        };
        assert_eq!(seg, [Pos2::new(rig.x(2.5), 50.0), Pos2::new(rig.x(2.5), 450.0)]);
        // The second day's first bar is one day (240 minutes) further.
        let [seg] = segments(&drawn(at(NEXT, 9, 35)))[..] else {
            panic!("one segment")
        };
        assert_eq!(seg[0].x, rig.x(242.5));
        // A plot that shows only the second day has no place for the first day's line.
        let frame = Frame {
            from: 240.0,
            px_per_minute: 4.0,
            ..rig.frame()
        };
        let first = line(at(DAY, 9, 35));
        assert!(shapes_of(|p| draw_layer(p, &frame, &[&first], Layer::Foreground)).is_empty());
    }

    #[test]
    fn an_object_before_the_first_day_is_not_drawn() {
        let rig = rig();
        let frame = rig.frame();
        let early = at(20_261_030, 10, 0);
        let objects = [
            object(Geometry::VLine { time_us: early }, style()),
            object(
                Geometry::Rect {
                    a: Anchor {
                        time_us: early,
                        price: price(12_000),
                    },
                    b: anchor(DAY, 10, 0, 18_000),
                },
                ObjectStyle { fill: true, ..style() },
            ),
        ];
        for o in &objects {
            assert!(!o.is_placeable(&rig.axis));
            assert!(shapes_of(|p| draw_layer(p, &frame, &[o], Layer::Foreground)).is_empty());
        }
        let line = object(Geometry::HLine { price: price(15_000) }, style());
        assert!(line.is_placeable(&rig.axis), "a horizontal line has no time");
    }

    #[test]
    fn a_rectangle_is_filled_then_outlined_whatever_the_order_of_its_corners() {
        let rig = rig();
        let frame = rig.frame();
        let filled = ObjectStyle { fill: true, ..style() };
        let corners = |a: Anchor, b: Anchor| object(Geometry::Rect { a, b }, filled);
        let (a, b) = (anchor(DAY, 10, 0, 12_000), anchor(DAY, 11, 0, 18_000));
        let drawn = |o: &ChartObject| shapes_of(|p| draw_layer(p, &frame, &[o], Layer::Foreground));
        let forward = drawn(&corners(a, b));
        let reversed = drawn(&corners(b, a));
        assert_eq!(format!("{forward:?}"), format!("{reversed:?}"));
        let Shape::Rect(fill) = &forward[0] else {
            panic!("the fill first: {forward:?}")
        };
        assert_eq!(fill.fill, Color32::from_rgba_unmultiplied(10, 20, 30, 80));
        // 10:00 is the end of axis minute 30 - 2.5 = 27.5; 11:00 of 87.5; 180 and 120 on the heights.
        assert_eq!(fill.rect.left(), rig.x(27.5));
        assert_eq!(fill.rect.right(), rig.x(87.5));
        assert_eq!((fill.rect.top(), fill.rect.bottom()), (y_of(180.0), y_of(120.0)));
        // The outline is a closed path of five points.
        let Shape::Path(outline) = &forward[1] else {
            panic!("the outline second: {forward:?}")
        };
        assert_eq!(outline.points.len(), 5);
        assert_eq!(outline.points[0], outline.points[4]);
        // Without a fill only the outline is drawn.
        let outline_only = drawn(&object(Geometry::Rect { a, b }, style()));
        assert_eq!(outline_only.len(), 1);
    }

    #[test]
    fn a_rectangle_without_width_or_height_is_a_line_or_nothing() {
        let rig = rig();
        let frame = rig.frame();
        let filled = ObjectStyle { fill: true, ..style() };
        let drawn = |a: Anchor, b: Anchor| {
            let o = object(Geometry::Rect { a, b }, filled);
            shapes_of(|p| draw_layer(p, &frame, &[&o], Layer::Foreground))
        };
        let a = anchor(DAY, 10, 0, 12_000);
        // No width: a vertical line and no fill.
        let thin = drawn(a, anchor(DAY, 10, 0, 18_000));
        assert_eq!(thin.len(), 1, "{thin:?}");
        let [seg] = segments(&thin)[..] else {
            panic!("a segment")
        };
        assert_eq!(seg[0].x, seg[1].x);
        // No height: a horizontal line.
        let flat = drawn(a, anchor(DAY, 11, 0, 12_000));
        let [seg] = segments(&flat)[..] else {
            panic!("a segment")
        };
        assert_eq!(seg[0].y, seg[1].y);
        assert_eq!(flat.len(), 1);
        // Neither: a point has nothing to draw.
        assert!(drawn(a, a).is_empty());
    }

    #[test]
    fn a_trend_line_runs_on_to_the_plot_edge_with_its_rays() {
        let rig = rig();
        let frame = rig.frame();
        let (a, b) = (anchor(DAY, 10, 0, 12_000), anchor(DAY, 11, 0, 14_000));
        let trend = |ray_left, ray_right| {
            let o = object(
                Geometry::Trend {
                    a,
                    b,
                    ray_left,
                    ray_right,
                },
                style(),
            );
            let shapes = shapes_of(|p| draw_layer(p, &frame, &[&o], Layer::Foreground));
            let [seg] = segments(&shapes)[..] else {
                panic!("one segment: {shapes:?}")
            };
            seg
        };
        let plain = trend(false, false);
        assert_eq!((plain[0].x, plain[1].x), (rig.x(27.5), rig.x(87.5)));
        let right = trend(false, true);
        assert_eq!((right[0], right[1].x), (plain[0], 1061.0));
        let left = trend(true, false);
        assert_eq!((left[0].x, left[1]), (99.0, plain[1]));
        // The carried-on ends lie on the same line.
        let slope = |s: [Pos2; 2]| (s[1].y - s[0].y) / (s[1].x - s[0].x);
        let both = trend(true, true);
        assert!((slope(both) - slope(plain)).abs() < 1e-4);
        // Points given right to left make the same line.
        let swapped = object(
            Geometry::Trend {
                a: b,
                b: a,
                ray_left: false,
                ray_right: true,
            },
            style(),
        );
        let shapes = shapes_of(|p| draw_layer(p, &frame, &[&swapped], Layer::Foreground));
        let [seg] = segments(&shapes)[..] else {
            panic!("one segment")
        };
        assert_eq!((seg[0].x.min(seg[1].x), seg[0].x.max(seg[1].x)), (rig.x(27.5), 1061.0));
    }

    #[test]
    fn a_trend_line_with_both_points_on_one_bar_is_not_carried_on() {
        let plot = Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(100.0, 100.0));
        let (p, q) = (Pos2::new(50.0, 10.0), Pos2::new(50.0, 90.0));
        assert_eq!(carried_on(plot, (p, q), (true, true)), (p, q));
        // A point already past the edge stays.
        let (p, q) = (Pos2::new(-20.0, 10.0), Pos2::new(150.0, 40.0));
        assert_eq!(carried_on(plot, (p, q), (true, true)), (p, q));
    }

    #[test]
    fn line_styles_make_a_segment_dashes_or_dots() {
        let (p, q) = (Pos2::new(0.0, 5.0), Pos2::new(200.0, 5.0));
        let solid = line_shapes(&[p, q], &style());
        assert!(matches!(solid[..], [Shape::LineSegment { .. }]));
        let dashed = line_shapes(
            &[p, q],
            &ObjectStyle {
                line: LineStyle::Dashed,
                ..style()
            },
        );
        assert!(dashed.len() > 10 && dashed.iter().all(|s| matches!(s, Shape::LineSegment { .. })));
        let dotted = line_shapes(
            &[p, q],
            &ObjectStyle {
                line: LineStyle::Dotted,
                ..style()
            },
        );
        assert!(dotted.len() > 20 && dotted.iter().all(|s| matches!(s, Shape::Circle(_))));
        // A width outside 1 to 5 is brought into it.
        let wide = line_shapes(&[p, q], &ObjectStyle { width: 40, ..style() });
        let Shape::LineSegment { stroke, .. } = &wide[0] else {
            panic!("a segment")
        };
        assert_eq!(stroke.width, 5.0);
        let none = line_shapes(&[p, q], &ObjectStyle { width: 0, ..style() });
        let Shape::LineSegment { stroke, .. } = &none[0] else {
            panic!("a segment")
        };
        assert_eq!(stroke.width, 1.0);
    }

    #[test]
    fn a_text_is_placed_by_its_align_point_and_boxed_on_request() {
        let rig = rig();
        let frame = rig.frame();
        let text = |align, boxed| {
            object(
                Geometry::Text {
                    at: anchor(DAY, 10, 0, 15_000),
                    text: "支撑\n压力".into(),
                    size: 13,
                    align,
                    boxed,
                },
                style(),
            )
        };
        let galley_rect = |align, boxed| {
            let o = text(align, boxed);
            let shapes = shapes_of(|p| draw_layer(p, &frame, &[&o], Layer::Foreground));
            let Some(Shape::Text(t)) = shapes.iter().find(|s| matches!(s, Shape::Text(_))) else {
                panic!("the text: {shapes:?}")
            };
            (Rect::from_min_size(t.pos, t.galley.size()), shapes.len())
        };
        let anchor_point = Pos2::new(rig.x(27.5), 250.0);
        let (below_left, plain) = galley_rect(TextAlign::BottomLeft, false);
        assert_eq!(
            (below_left.left(), below_left.bottom()),
            (anchor_point.x, anchor_point.y)
        );
        assert_eq!(plain, 1);
        let (centre, _) = galley_rect(TextAlign::Center, false);
        assert!((centre.center() - anchor_point).length() < 0.5);
        let (top_right, _) = galley_rect(TextAlign::TopRight, false);
        assert_eq!((top_right.right(), top_right.top()), (anchor_point.x, anchor_point.y));
        // Two lines are taller than one.
        assert!(below_left.height() > 20.0, "{below_left:?}");
        let (_, boxed) = galley_rect(TextAlign::BottomLeft, true);
        assert_eq!(boxed, 3, "the box, its frame and the text");
        // An empty text draws nothing.
        let empty = object(
            Geometry::Text {
                at: anchor(DAY, 10, 0, 15_000),
                text: String::new(),
                size: 13,
                align: TextAlign::Left,
                boxed: true,
            },
            style(),
        );
        assert!(shapes_of(|p| draw_layer(p, &frame, &[&empty], Layer::Foreground)).is_empty());
    }

    /// An arrow pointing in `dir` at 10:00 on the first day and 150.00, as large as a fill's.
    fn arrow(id: ObjectId, dir: ArrowDir) -> ChartObject {
        let mut look = style();
        look.width = 1;
        let at = anchor(DAY, 10, 0, 15_000);
        with_id(id, object(Geometry::Arrow { at, dir }, look))
    }

    #[test]
    fn an_arrow_is_drawn_like_a_fills_in_its_own_colour_and_grows_with_its_width() {
        let rig = rig();
        let point = spot(27.5, 15_000);
        let parts = |object: &ChartObject| -> Vec<(Vec<Pos2>, Color32)> {
            let frame = rig.frame();
            shapes_of(|p| draw_layer(p, &frame, &[object], Layer::Foreground))
                .into_iter()
                .map(|s| match s {
                    Shape::Path(p) => (p.points, p.fill),
                    other => panic!("{other:?}"),
                })
                .collect()
        };
        for dir in [ArrowDir::Up, ArrowDir::Down, ArrowDir::Left, ArrowDir::Right] {
            let drawn = parts(&arrow(1, dir));
            let expected = arrow_parts(arrow_tip(point, dir), dir, 1.0);
            assert_eq!(drawn.len(), 4, "{dir:?}: framed, then the arrow");
            for (n, (points, color)) in drawn[2..].iter().enumerate() {
                assert_eq!(points, &expected[n], "{dir:?}");
                assert_eq!(*color, Color32::from_rgb(10, 20, 30), "{dir:?}");
            }
            assert_ne!(drawn[0].1, drawn[2].1, "{dir:?}: the frame is the chart's background");
        }
        let mut large = arrow(1, ArrowDir::Up);
        large.style.width = 3;
        assert_eq!(
            parts(&large)[2].0,
            arrow_parts(arrow_tip(point, ArrowDir::Up), ArrowDir::Up, 2.0)[0]
        );
    }

    #[test]
    fn an_arrow_is_picked_inside_its_box_framed_when_selected_and_labelled_at_its_right() {
        let rig = rig();
        let point = spot(27.5, 15_000);
        let up = arrow(1, ArrowDir::Up);
        let one = std::slice::from_ref(&up);
        // The arrow lies below its point: 14 pixels down it is, above the point it is not.
        assert_eq!(hit(&rig, one, None, point + Vec2::new(0.0, 8.0)), Some(Hit::Body(1)));
        assert_eq!(hit(&rig, one, None, point + Vec2::new(0.0, -8.0)), None);
        assert_eq!(hit(&rig, one, None, point + Vec2::new(14.0, 8.0)), None);
        let down = arrow(1, ArrowDir::Down);
        let one = std::slice::from_ref(&down);
        assert_eq!(hit(&rig, one, None, point + Vec2::new(0.0, -8.0)), Some(Hit::Body(1)));
        // Selected: one frame around it, no squares, and no handle to take.
        let frame = rig.frame();
        let box_of_up = arrow_box(point, ArrowDir::Up, &up.style);
        let overlay = |selected| shapes_of(|p| draw_overlay((p, p), &frame, &[&up], selected));
        assert!(overlay(None).is_empty());
        let drawn = overlay(Some(1));
        let [Shape::Rect(r)] = &drawn[..] else {
            panic!("{drawn:?}")
        };
        assert_eq!(r.rect, box_of_up.expand(ARROW_FRAME_PAD));
        assert_eq!(
            hit(&rig, std::slice::from_ref(&up), Some(1), box_of_up.left_top()),
            Some(Hit::Body(1))
        );
        // The label begins right of the arrow.
        let mut named = arrow(1, ArrowDir::Up);
        named.label = Some("note".into());
        let drawn = shapes_of(|p| draw_overlay((p, p), &frame, &[&named], None));
        let [Shape::Text(t)] = &drawn[..] else {
            panic!("{drawn:?}")
        };
        assert!(t.pos.x > box_of_up.right() && t.pos.y < box_of_up.center().y);
    }

    #[test]
    fn every_object_is_in_one_layer_by_its_background_flag() {
        let rig = rig();
        let frame = rig.frame();
        let behind = object(
            Geometry::HLine { price: price(15_000) },
            ObjectStyle {
                background: true,
                ..style()
            },
        );
        let front = object(Geometry::HLine { price: price(16_000) }, style());
        let objects = [&behind, &front];
        let heights = |layer| {
            let shapes = shapes_of(|p| draw_layer(p, &frame, &objects, layer));
            segments(&shapes).iter().map(|s| s[0].y).collect::<Vec<_>>()
        };
        assert_eq!(heights(Layer::Background), [250.0]);
        assert_eq!(heights(Layer::Foreground), [y_of(160.0)]);
    }

    #[test]
    fn the_overlay_draws_labels_price_boxes_edge_marks_and_the_handles_of_the_selection() {
        let rig = rig();
        let frame = rig.frame();
        let mut line = object(Geometry::HLine { price: price(15_000) }, style());
        line.label = Some("压力".into());
        line.show_price = true;
        let overlay = |objects: &[&ChartObject], selected| {
            shapes_of(|p| draw_overlay((p, &p.with_clip_rect(frame.plot)), &frame, objects, selected))
        };
        let texts = |shapes: &[Shape]| {
            shapes
                .iter()
                .filter_map(|s| match s {
                    Shape::Text(t) => Some(t.galley.text().to_string()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let drawn = overlay(&[&line], None);
        assert_eq!(texts(&drawn), ["压力", "150.00"]);
        // Without the price flag and a label there is nothing over a line on the plot.
        let bare = object(Geometry::HLine { price: price(15_000) }, style());
        assert!(overlay(&[&bare], None).is_empty());
        // Outside the plot the price is at the edge with a triangle, whether asked for or not.
        let high = object(Geometry::HLine { price: price(25_000) }, style());
        let low = object(Geometry::HLine { price: price(5_000) }, style());
        for (o, edge_is_top) in [(&high, true), (&low, false)] {
            let shapes = overlay(&[o], None);
            assert_eq!(texts(&shapes).len(), 1, "{shapes:?}");
            assert!(shapes
                .iter()
                .any(|s| matches!(s, Shape::Path(p) if p.points.len() == 3)));
            let Some(Shape::Rect(b)) = shapes.iter().find(|s| matches!(s, Shape::Rect(_))) else {
                panic!("a box")
            };
            let edge = if edge_is_top {
                b.rect.top() == 50.0
            } else {
                b.rect.bottom() == 450.0
            };
            assert!(edge && b.rect.right() <= 1060.0, "{b:?}");
        }
        // Two marks at one edge do not cover each other.
        let shapes = overlay(&[&high, &high], None);
        let boxes: Vec<Rect> = shapes
            .iter()
            .filter_map(|s| match s {
                Shape::Rect(r) => Some(r.rect),
                _ => None,
            })
            .collect();
        assert!(boxes.len() == 2 && !boxes[0].intersects(boxes[1]), "{boxes:?}");
        // The selected rectangle has four handles, a trend line two, a horizontal line two marks; an
        // object not selected, or locked, has none.
        let (a, b) = (anchor(DAY, 10, 0, 12_000), anchor(DAY, 11, 0, 18_000));
        let rect = object(Geometry::Rect { a, b }, style());
        let trend = object(
            Geometry::Trend {
                a,
                b,
                ray_left: false,
                ray_right: false,
            },
            style(),
        );
        let handles = |o: &ChartObject, selected| {
            overlay(&[o], selected)
                .iter()
                .filter(|s| matches!(s, Shape::Rect(r) if r.rect.size() == Vec2::splat(HANDLE) && r.fill == theme::CROSSHAIR_TEXT))
                .count()
        };
        assert_eq!(
            (
                handles(&rect, Some(1)),
                handles(&trend, Some(1)),
                handles(&bare, Some(1))
            ),
            (4, 2, 2)
        );
        assert_eq!((handles(&rect, None), handles(&rect, Some(2))), (0, 0));
        let locked = ChartObject {
            selectable: false,
            ..rect
        };
        assert_eq!(handles(&locked, Some(1)), 0);
    }

    #[test]
    fn a_label_sits_at_the_right_end_of_a_line_and_in_a_rectangles_upper_left_corner() {
        let rig = rig();
        let frame = rig.frame();
        let label_at = |geometry| {
            let mut o = object(geometry, style());
            o.label = Some("x".into());
            let shapes = shapes_of(|p| draw_overlay((p, &p.with_clip_rect(frame.plot)), &frame, &[&o], None));
            let Some(Shape::Text(t)) = shapes.into_iter().find(|s| matches!(s, Shape::Text(_))) else {
                panic!("a label")
            };
            Rect::from_min_size(t.pos, t.galley.size())
        };
        let (a, b) = (anchor(DAY, 10, 0, 12_000), anchor(DAY, 11, 0, 18_000));
        let r = label_at(Geometry::Rect { a: b, b: a });
        assert!((r.left() - (rig.x(27.5) + 3.0)).abs() < 0.5 && (r.top() - (y_of(180.0) + 2.0)).abs() < 0.5);
        let r = label_at(Geometry::Trend {
            a: b,
            b: a,
            ray_left: false,
            ray_right: false,
        });
        assert!(r.left() > rig.x(87.5), "right of the right end: {r:?}");
        let r = label_at(Geometry::VLine {
            time_us: at(DAY, 10, 0),
        });
        assert!(r.left() > rig.x(27.5) && r.top() > 50.0 && r.top() < 60.0, "{r:?}");
        let r = label_at(Geometry::HLine { price: price(15_000) });
        assert!(r.right() <= 1060.0 && r.bottom() <= 250.0, "{r:?}");
    }

    #[test]
    fn what_is_shown_is_the_symbols_objects_and_the_draft_except_in_a_screenshot() {
        let mut layer = ChartObjects::default();
        let mine = object(Geometry::HLine { price: price(15_000) }, style());
        let other = ChartObject {
            id: 2,
            symbol: "000001".into(),
            ..mine.clone()
        };
        layer.set(vec![mine.clone(), other]);
        layer.set_preview(Some(ChartObject {
            geometry: Geometry::HLine { price: price(16_000) },
            ..mine.clone()
        }));
        let geometries = |screenshot| {
            shown(&layer, Some("600519"), screenshot)
                .iter()
                .map(|o| o.geometry.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(geometries(false), [Geometry::HLine { price: price(16_000) }]);
        assert_eq!(geometries(true), [mine.geometry]);
        assert!(shown(&layer, None, false).is_empty());
    }

    #[test]
    fn the_default_styles_follow_the_tools() {
        let style = |tool| default_style(tool);
        for tool in [
            DrawTool::Rect,
            DrawTool::FilledRect,
            DrawTool::HLine,
            DrawTool::VLine,
            DrawTool::Trend,
            DrawTool::Text,
        ] {
            let s = style(tool);
            assert_eq!(s.rgba[3], 255, "{tool:?} is opaque");
            assert_ne!(s.rgba, theme::BUY.to_array(), "{tool:?} is not the colour of a buy");
            assert_eq!(s.width, 1);
        }
        let filled = style(DrawTool::FilledRect);
        assert!(filled.fill && filled.background && filled.fill_alpha == 51);
        assert_eq!(filled.rgba, theme::SELL.to_array());
        assert!(!style(DrawTool::Rect).fill && !style(DrawTool::Rect).background);
        assert_eq!(style(DrawTool::VLine).line, LineStyle::Dashed);
        assert_eq!(style(DrawTool::HLine).line, LineStyle::Solid);
        assert_eq!(style(DrawTool::Trend).rgba, theme::SELL.to_array());
        // Arrows look like the fills' ones: a buy's up, a sell's down.
        assert_eq!(style(DrawTool::Arrow(ArrowDir::Up)).rgba, theme::BUY.to_array());
        assert_eq!(style(DrawTool::Arrow(ArrowDir::Down)).rgba, theme::SELL.to_array());
        assert_eq!(
            style(DrawTool::Arrow(ArrowDir::Left)),
            style(DrawTool::Arrow(ArrowDir::Right))
        );
    }

    #[test]
    fn a_chosen_colour_replaces_the_tools_colour_and_nothing_else() {
        for tool in [DrawTool::HLine, DrawTool::FilledRect, DrawTool::Arrow(ArrowDir::Down)] {
            assert_eq!(new_style(tool, None), default_style(tool));
            let own = new_style(tool, Some([1, 2, 3]));
            assert_eq!(own.rgba, [1, 2, 3, 255], "{tool:?}");
            let like_the_tool = ObjectStyle {
                rgba: default_style(tool).rgba,
                ..own
            };
            assert_eq!(like_the_tool, default_style(tool), "{tool:?}");
        }
    }

    #[test]
    fn the_label_colour_reads_on_the_fill() {
        assert_eq!(readable_on(Color32::from_rgb(0xCF, 0xE6, 0xDA)), Color32::BLACK);
        assert_eq!(readable_on(Color32::from_rgb(40, 60, 200)), theme::ORDER_LABEL_TEXT);
        // The helpers of the rig agree with the axis: two days of 240 minutes.
        assert_eq!(TradingAxis::cna().span() * 2.0, 480.0);
        assert_eq!(day_number(NaiveDate::from_ymd_opt(2026, 11, 2).unwrap()), DAY);
    }

    // --- The pointer: what it is on, and the gestures.

    /// The rig's chart as the layer's projection of the previous frame.
    fn projection(rig: &Rig) -> Projection {
        Projection {
            symbol: "600519".into(),
            plot: [rig.plot.left(), rig.plot.top(), rig.plot.right(), rig.plot.bottom()],
            axis: rig.axis.clone(),
            from: 0.0,
            px_per_minute: 2.0,
            lo: 100.0,
            hi: 200.0,
        }
    }

    /// A text of 40 x 16 points wherever it is.
    fn text_size(_: &ChartObject) -> Vec2 {
        Vec2::new(40.0, 16.0)
    }

    fn hit(rig: &Rig, objects: &[ChartObject], selected: Option<ObjectId>, pos: Pos2) -> Option<Hit> {
        let refs: Vec<&ChartObject> = objects.iter().collect();
        hit_test(&rig.frame(), &refs, selected, pos, &text_size)
    }

    fn with_id(id: ObjectId, mut object: ChartObject) -> ChartObject {
        object.id = id;
        object
    }

    /// A rectangle between 10:00 of the first day at 120.00 and 10:30 at 160.00.
    fn rect_object(id: ObjectId, filled: bool) -> ChartObject {
        let mut style = style();
        style.fill = filled;
        with_id(
            id,
            object(
                Geometry::Rect {
                    a: anchor(DAY, 10, 0, 12_000),
                    b: anchor(DAY, 10, 30, 16_000),
                },
                style,
            ),
        )
    }

    #[test]
    fn the_pointer_is_on_a_line_within_five_pixels_of_it_and_a_locked_one_is_not_picked() {
        let rig = rig();
        let line = with_id(1, object(Geometry::HLine { price: price(15_000) }, style()));
        let on = |objects: &[ChartObject], y: f32| hit(&rig, objects, None, Pos2::new(500.0, y));
        assert_eq!(on(std::slice::from_ref(&line), 250.0), Some(Hit::Body(1)));
        assert_eq!(on(std::slice::from_ref(&line), 255.0), Some(Hit::Body(1)));
        assert_eq!(on(std::slice::from_ref(&line), 245.0), Some(Hit::Body(1)));
        assert_eq!(on(std::slice::from_ref(&line), 255.5), None);
        assert_eq!(on(std::slice::from_ref(&line), 244.0), None);
        let locked = ChartObject {
            selectable: false,
            ..line.clone()
        };
        assert_eq!(on(&[locked], 250.0), None);
        // A vertical line is picked by its x, over the whole height.
        let x = rig.x(27.5);
        let vline = with_id(
            2,
            object(
                Geometry::VLine {
                    time_us: at(DAY, 10, 0),
                },
                style(),
            ),
        );
        let near = |dx: f32, y: f32| hit(&rig, std::slice::from_ref(&vline), None, Pos2::new(x + dx, y));
        assert_eq!(near(4.0, 60.0), Some(Hit::Body(2)));
        assert_eq!(near(-5.0, 440.0), Some(Hit::Body(2)));
        assert_eq!(near(6.0, 200.0), None);
    }

    #[test]
    fn a_trend_line_is_picked_along_its_segment_and_along_its_rays() {
        let rig = rig();
        // From (155, 350) to (255, 150): slope -2.
        let mut trend = with_id(
            1,
            object(
                Geometry::Trend {
                    a: anchor(DAY, 10, 0, 12_500),
                    b: anchor(DAY, 10, 25, 17_500),
                    ray_left: false,
                    ray_right: false,
                },
                style(),
            ),
        );
        let (p, q) = (Pos2::new(rig.x(27.5), 350.0), Pos2::new(rig.x(52.5), 150.0));
        let along = |objects: &[ChartObject], at: Pos2| hit(&rig, objects, None, at);
        let middle = p + (q - p) * 0.5;
        assert_eq!(along(&[trend.clone()], middle), Some(Hit::Body(1)));
        assert_eq!(
            along(&[trend.clone()], middle + Vec2::new(0.0, 4.0)),
            Some(Hit::Body(1))
        );
        assert_eq!(along(&[trend.clone()], middle + Vec2::new(0.0, 30.0)), None);
        // Past the end point the segment stops, a ray runs on.
        let past = q + (q - p) * 0.5;
        assert_eq!(along(&[trend.clone()], past), None);
        if let Geometry::Trend { ray_right, .. } = &mut trend.geometry {
            *ray_right = true;
        }
        assert_eq!(along(&[trend.clone()], past), Some(Hit::Body(1)));
    }

    #[test]
    fn an_unfilled_rectangle_is_picked_by_its_edge_a_filled_one_by_its_area() {
        let rig = rig();
        // Corners at 10:00 and 120.00 (y 370) and at 10:30 and 160.00 (y 210).
        let (left, right) = (rig.x(27.5), rig.x(57.5));
        let inside = Pos2::new((left + right) / 2.0, 290.0);
        let edge = Pos2::new((left + right) / 2.0, 370.0);
        let outline = [rect_object(1, false)];
        let filled = [rect_object(2, true)];
        assert_eq!(hit(&rig, &outline, None, edge), Some(Hit::Body(1)));
        assert_eq!(
            hit(&rig, &outline, None, edge + Vec2::new(0.0, 5.0)),
            Some(Hit::Body(1))
        );
        assert_eq!(
            hit(&rig, &outline, None, inside),
            None,
            "the inside of an outline is the chart's"
        );
        assert_eq!(hit(&rig, &filled, None, inside), Some(Hit::Body(2)));
        assert_eq!(hit(&rig, &filled, None, edge + Vec2::new(0.0, 5.0)), Some(Hit::Body(2)));
        assert_eq!(hit(&rig, &filled, None, edge + Vec2::new(0.0, 8.0)), None);
    }

    #[test]
    fn a_text_is_picked_inside_its_box_and_the_handles_of_the_selected_object_come_first() {
        let rig = rig();
        let at_point = Pos2::new(rig.x(27.5), 250.0);
        let text = with_id(
            1,
            object(
                Geometry::Text {
                    at: anchor(DAY, 10, 0, 15_000),
                    text: "memo".into(),
                    size: 13,
                    align: TextAlign::BottomLeft,
                    boxed: false,
                },
                style(),
            ),
        );
        // 40 x 16 above and right of the anchor, with 4 points around.
        assert_eq!(
            hit(
                &rig,
                std::slice::from_ref(&text),
                None,
                at_point + Vec2::new(20.0, -8.0)
            ),
            Some(Hit::Body(1))
        );
        assert_eq!(
            hit(
                &rig,
                std::slice::from_ref(&text),
                None,
                at_point + Vec2::new(46.0, -8.0)
            ),
            None
        );
        // A selected rectangle's corner is a handle, also under a line that crosses it.
        let rect = rect_object(2, false);
        let corner = spot(27.5, 12_000);
        let line = with_id(3, object(Geometry::HLine { price: price(12_000) }, style()));
        let objects = [rect, line];
        assert_eq!(hit(&rig, &objects, None, corner), Some(Hit::Body(3)));
        assert_eq!(
            hit(&rig, &objects, Some(2), corner + Vec2::new(4.0, 4.0)),
            Some(Hit::Handle { id: 2, index: 3 })
        );
        // A locked selection has no handles.
        let locked = [ChartObject {
            selectable: false,
            ..objects[0].clone()
        }];
        assert_eq!(hit(&rig, &locked, Some(2), corner), None);
    }

    #[test]
    fn objects_over_the_candles_are_picked_before_those_under_them_and_the_last_drawn_first() {
        let rig = rig();
        let mut under_style = style();
        under_style.background = true;
        let under = with_id(1, object(Geometry::HLine { price: price(15_000) }, under_style));
        let first = with_id(2, object(Geometry::HLine { price: price(15_000) }, style()));
        let last = with_id(3, object(Geometry::HLine { price: price(15_000) }, style()));
        let on = Pos2::new(500.0, 250.0);
        assert_eq!(hit(&rig, std::slice::from_ref(&under), None, on), Some(Hit::Body(1)));
        assert_eq!(hit(&rig, &[under.clone(), first.clone()], None, on), Some(Hit::Body(2)));
        assert_eq!(hit(&rig, &[under, first, last], None, on), Some(Hit::Body(3)));
    }

    /// A layer on the rig's chart and the frames of a pointer that works it.
    struct Stage {
        layer: ChartObjects,
        projection: Projection,
    }

    impl Stage {
        fn new(objects: Vec<ChartObject>) -> Self {
            let mut layer = ChartObjects::default();
            layer.set(objects);
            Stage {
                layer,
                projection: projection(&rig()),
            }
        }

        /// One frame of the pointer at `pos`.
        fn frame(&mut self, pos: Pos2, change: impl FnOnce(&mut Pointer)) -> Claim {
            let mut input = Pointer {
                pos: Some(pos),
                hovered: true,
                ..Pointer::default()
            };
            change(&mut input);
            step(&mut self.layer, &self.projection, &input, &text_size)
        }

        fn press(&mut self, pos: Pos2) -> Claim {
            self.frame(pos, |p| {
                p.press = true;
                p.press_pos = Some(pos);
                p.down = true;
            })
        }

        fn drag(&mut self, from: Pos2, to: Pos2) -> Claim {
            self.frame(to, |p| {
                p.press_pos = Some(from);
                p.down = true;
            })
        }

        fn release(&mut self, pos: Pos2) -> Claim {
            self.frame(pos, |p| {
                p.release = true;
                p.click = false;
            })
        }

        fn click(&mut self, pos: Pos2) {
            self.press(pos);
            self.frame(pos, |p| {
                p.release = true;
                p.click = true;
            });
        }

        fn events(&mut self) -> Vec<ObjectEvent> {
            self.layer.take_events()
        }
    }

    /// The point on the rig's plot at axis minute `pos` and `cents`.
    fn spot(pos: f64, cents: i64) -> Pos2 {
        Pos2::new(rig().x(pos), y_of(cents as f64 / 100.0))
    }

    #[test]
    fn a_rectangle_is_drawn_by_a_drag_and_the_tool_is_let_go_of() {
        let mut stage = Stage::new(Vec::new());
        stage.layer.set_tool(Some(DrawTool::FilledRect));
        let (from, to) = (spot(27.5, 12_000), spot(57.5, 16_000));
        assert!(stage.press(from).pointer, "a picked tool takes the pointer");
        let drag = stage.drag(from, spot(40.0, 14_000));
        assert!(drag.pointer && drag.wheel && drag.cursor == Some(CursorIcon::Crosshair));
        assert!(
            stage.layer.sketch().is_some(),
            "the rectangle is shown while it is drawn"
        );
        assert!(stage.events().is_empty(), "nothing is told before the button goes up");
        stage.drag(from, to);
        stage.release(to);
        let Gesture::Idle = stage.layer.gesture() else {
            panic!("{:?}", stage.layer.gesture())
        };
        assert_eq!(stage.layer.tool(), None);
        let created = Geometry::Rect {
            a: anchor(DAY, 10, 0, 12_000),
            b: anchor(DAY, 10, 30, 16_000),
        };
        assert_eq!(
            stage.events(),
            [
                ObjectEvent::Created {
                    tool: DrawTool::FilledRect,
                    symbol: "600519".into(),
                    geometry: created
                },
                ObjectEvent::ToolDone
            ]
        );
        assert_eq!(
            stage.layer.sketch(),
            None,
            "the draft goes once the host took the events"
        );
    }

    #[test]
    fn the_draft_of_a_made_object_stays_until_the_events_are_taken() {
        let mut stage = Stage::new(Vec::new());
        stage.layer.set_tool(Some(DrawTool::Rect));
        let (from, to) = (spot(27.5, 12_000), spot(57.5, 16_000));
        stage.press(from);
        stage.drag(from, to);
        stage.release(to);
        let sketch = stage.layer.sketch().expect("the draft stands in for the object");
        assert_eq!(
            (sketch.id, sketch.symbol.as_str(), sketch.selectable),
            (SKETCH_ID, "600519", false)
        );
        assert_eq!(stage.layer.drawn("600519").len(), 1);
        stage.events();
        assert!(stage.layer.drawn("600519").is_empty());
    }

    #[test]
    fn a_line_and_a_text_are_made_by_one_click() {
        for (tool, geometry) in [
            (DrawTool::HLine, Geometry::HLine { price: price(14_000) }),
            (
                DrawTool::VLine,
                Geometry::VLine {
                    time_us: at(DAY, 10, 0),
                },
            ),
            (
                DrawTool::Text,
                Geometry::Text {
                    at: anchor(DAY, 10, 0, 14_000),
                    text: String::new(),
                    size: 13,
                    align: TextAlign::BottomLeft,
                    boxed: false,
                },
            ),
        ] {
            let mut stage = Stage::new(Vec::new());
            stage.layer.set_tool(Some(tool));
            stage.click(spot(27.5, 14_000));
            assert_eq!(
                stage.events(),
                [
                    ObjectEvent::Created {
                        tool,
                        symbol: "600519".into(),
                        geometry
                    },
                    ObjectEvent::ToolDone
                ],
                "{tool:?}"
            );
            assert_eq!(stage.layer.tool(), None);
        }
    }

    #[test]
    fn an_arrow_is_made_by_one_click_and_what_is_made_is_shown_in_the_chosen_colour() {
        let mut stage = Stage::new(Vec::new());
        let at = spot(27.5, 14_000);
        stage.layer.set_tool(Some(DrawTool::Arrow(ArrowDir::Right)));
        stage.click(at);
        assert_eq!(
            stage.layer.sketch().unwrap().style.rgba,
            default_style(DrawTool::Arrow(ArrowDir::Right)).rgba
        );
        let events = stage.events();
        let expected = Geometry::Arrow {
            at: anchor(DAY, 10, 0, 14_000),
            dir: ArrowDir::Right,
        };
        assert!(
            matches!(&events[0], ObjectEvent::Created { geometry, .. } if *geometry == expected),
            "{events:?}"
        );
        assert_eq!(events[1], ObjectEvent::ToolDone);
        // With a colour chosen the draft has it, while it is dragged and after the release.
        stage.layer.set_pen(Some([9, 8, 7]));
        stage.layer.set_tool(Some(DrawTool::Rect));
        let to = spot(57.5, 16_000);
        stage.press(at);
        stage.drag(at, to);
        assert_eq!(stage.layer.sketch().unwrap().style.rgba, [9, 8, 7, 255]);
        stage.release(to);
        assert_eq!(stage.layer.sketch().unwrap().style.rgba, [9, 8, 7, 255]);
        assert_eq!(
            stage.layer.pen(),
            Some([9, 8, 7]),
            "the colour stays for the next object"
        );
    }

    #[test]
    fn a_trend_line_may_also_be_made_by_two_clicks() {
        let mut stage = Stage::new(Vec::new());
        stage.layer.set_tool(Some(DrawTool::Trend));
        stage.click(spot(27.5, 12_000));
        assert!(stage.events().is_empty());
        assert!(
            matches!(stage.layer.gesture(), Gesture::WaitingSecond { down: false, .. }),
            "{:?}",
            stage.layer.gesture()
        );
        assert_eq!(
            stage.layer.tool(),
            Some(DrawTool::Trend),
            "the tool waits for its second point"
        );
        stage.frame(spot(40.0, 14_000), |_| {});
        assert!(stage.layer.sketch().is_some(), "the line follows the pointer");
        stage.click(spot(57.5, 16_000));
        let events = stage.events();
        assert_eq!(events.len(), 2);
        assert!(matches!(
            &events[0],
            ObjectEvent::Created { tool: DrawTool::Trend, geometry: Geometry::Trend { a, b, .. }, .. }
                if *a == anchor(DAY, 10, 0, 12_000) && *b == anchor(DAY, 10, 30, 16_000)
        ));
        assert_eq!(events[1], ObjectEvent::ToolDone);
    }

    #[test]
    fn escape_gives_up_what_is_being_made_or_dragged() {
        // A rectangle being drawn: the tool goes with it.
        let mut stage = Stage::new(Vec::new());
        stage.layer.set_tool(Some(DrawTool::Rect));
        let (from, to) = (spot(27.5, 12_000), spot(57.5, 16_000));
        stage.press(from);
        stage.drag(from, to);
        stage.frame(to, |p| p.escape = true);
        assert_eq!((stage.layer.gesture(), stage.layer.tool()), (&Gesture::Idle, None));
        assert_eq!(stage.events(), [ObjectEvent::ToolDone]);
        assert_eq!(stage.layer.sketch(), None);
        // The first point of a trend line.
        stage.layer.set_tool(Some(DrawTool::Trend));
        stage.click(from);
        stage.frame(to, |p| p.escape = true);
        assert_eq!((stage.layer.gesture(), stage.layer.tool()), (&Gesture::Idle, None));
        assert_eq!(stage.events(), [ObjectEvent::ToolDone]);
        // An object being dragged goes back and tells nothing.
        let line = with_id(1, object(Geometry::HLine { price: price(15_000) }, style()));
        let mut stage = Stage::new(vec![line]);
        let on = spot(30.0, 15_000);
        stage.press(on);
        stage.drag(on, spot(30.0, 17_000));
        assert!(stage.layer.sketch().is_some());
        stage.frame(spot(30.0, 17_000), |p| p.escape = true);
        assert_eq!(stage.layer.gesture(), &Gesture::Idle);
        assert_eq!(stage.layer.sketch(), None);
        assert_eq!(stage.events(), [ObjectEvent::Selected(Some(1))]);
        // Escape with no gesture is not the layer's.
        let claim = stage.frame(on, |p| p.escape = true);
        assert!(!claim.pointer && stage.events().is_empty());
    }

    #[test]
    fn a_body_is_picked_by_a_press_and_moved_by_a_drag_and_told_once_on_release() {
        let line = with_id(1, object(Geometry::HLine { price: price(15_000) }, style()));
        let mut stage = Stage::new(vec![line]);
        let on = spot(30.0, 15_000);
        let claim = stage.press(on);
        assert!(claim.pointer && claim.wheel, "the press is the layer's");
        assert_eq!(stage.layer.selected(), Some(1));
        // 40 px up is 10.00 more.
        let up = Pos2::new(on.x, on.y - 40.0);
        let claim = stage.drag(on, up);
        assert!(claim.pointer && claim.cursor == Some(CursorIcon::Grabbing));
        assert_eq!(
            stage.layer.sketch().map(|s| s.geometry.clone()),
            Some(Geometry::HLine { price: price(16_000) })
        );
        assert_eq!(
            stage.events(),
            [ObjectEvent::Selected(Some(1))],
            "nothing more while it is dragged"
        );
        stage.release(up);
        assert_eq!(
            stage.events(),
            [ObjectEvent::Changed {
                id: 1,
                geometry: Geometry::HLine { price: price(16_000) }
            }]
        );
        assert_eq!(stage.layer.gesture(), &Gesture::Idle);
    }

    #[test]
    fn a_body_moves_by_slots_in_time_and_stops_at_the_plots_edge() {
        let vline = with_id(
            1,
            object(
                Geometry::VLine {
                    time_us: at(DAY, 11, 25),
                },
                style(),
            ),
        );
        let mut stage = Stage::new(vec![vline]);
        let on = spot(0.0, 15_000);
        let on = Pos2::new(rig().x(112.5), on.y);
        stage.press(on);
        // Three slots (10 px each) to the right cross the lunch break: 11:25 + 3 = 13:10.
        let to = Pos2::new(on.x + 30.0, on.y);
        stage.drag(on, to);
        stage.release(to);
        let events = stage.events();
        assert_eq!(
            events.last(),
            Some(&ObjectEvent::Changed {
                id: 1,
                geometry: Geometry::VLine {
                    time_us: at(DAY, 13, 10)
                }
            })
        );
    }

    #[test]
    fn a_press_that_does_not_move_far_is_a_click_and_changes_nothing() {
        let line = with_id(1, object(Geometry::HLine { price: price(15_000) }, style()));
        let mut stage = Stage::new(vec![line]);
        let on = spot(30.0, 15_000);
        stage.press(on);
        stage.drag(on, on + Vec2::new(2.0, 2.0));
        assert_eq!(stage.layer.sketch(), None);
        stage.release(on);
        assert_eq!(stage.events(), [ObjectEvent::Selected(Some(1))]);
    }

    #[test]
    fn a_handle_of_the_selected_rectangle_reshapes_it_keeping_the_opposite_corner() {
        let mut stage = Stage::new(vec![rect_object(1, false)]);
        stage.layer.select(Some(1));
        // The upper right corner: 11:00 at 160.00.
        let corner = spot(57.5, 16_000);
        stage.press(corner);
        let to = spot(77.5, 18_000);
        stage.drag(corner, to);
        stage.release(to);
        assert_eq!(
            stage.events(),
            [ObjectEvent::Changed {
                id: 1,
                geometry: Geometry::Rect {
                    a: anchor(DAY, 10, 50, 18_000),
                    b: anchor(DAY, 10, 0, 12_000),
                }
            }]
        );
    }

    #[test]
    fn a_double_click_on_an_object_asks_for_its_properties_and_one_on_the_chart_is_not_taken() {
        let line = with_id(1, object(Geometry::HLine { price: price(15_000) }, style()));
        let mut stage = Stage::new(vec![line]);
        let on = spot(30.0, 15_000);
        stage.click(on);
        stage.press(on);
        let claim = stage.frame(on, |p| {
            p.release = true;
            p.click = true;
            p.double = true;
        });
        assert!(claim.pointer, "the double click is not the chart's");
        assert_eq!(
            stage.events(),
            [ObjectEvent::Selected(Some(1)), ObjectEvent::OpenProperties { id: 1 }]
        );
        // Empty space: the chart's.
        let empty = spot(30.0, 12_000);
        stage.press(empty);
        let claim = stage.frame(empty, |p| {
            p.release = true;
            p.click = true;
            p.double = true;
        });
        assert!(!claim.pointer && !claim.wheel);
    }

    #[test]
    fn a_click_on_the_chart_takes_the_selection_away_and_a_press_there_is_the_charts() {
        let line = with_id(1, object(Geometry::HLine { price: price(15_000) }, style()));
        let mut stage = Stage::new(vec![line]);
        stage.click(spot(30.0, 15_000));
        stage.events();
        let empty = spot(30.0, 12_000);
        let claim = stage.press(empty);
        assert!(!claim.pointer && !claim.wheel && claim.cursor.is_none());
        stage.frame(empty, |p| {
            p.release = true;
            p.click = true;
        });
        assert_eq!(stage.layer.selected(), None);
        assert_eq!(stage.events(), [ObjectEvent::Selected(None)]);
        // A drag that began on the chart is not a click.
        stage.click(spot(30.0, 15_000));
        stage.events();
        stage.press(empty);
        stage.drag(empty, empty + Vec2::new(30.0, 0.0));
        stage.release(empty + Vec2::new(30.0, 0.0));
        assert_eq!(stage.layer.selected(), Some(1));
        assert!(stage.events().is_empty());
    }

    #[test]
    fn a_locked_object_is_not_dragged_and_a_press_on_it_is_the_charts() {
        let line = ChartObject {
            selectable: false,
            ..with_id(1, object(Geometry::HLine { price: price(15_000) }, style()))
        };
        let mut stage = Stage::new(vec![line]);
        let on = spot(30.0, 15_000);
        let claim = stage.press(on);
        assert!(!claim.pointer);
        assert_eq!(stage.layer.gesture(), &Gesture::Idle);
        assert!(stage.events().is_empty());
    }

    #[test]
    fn a_right_click_on_an_object_is_the_layers_and_one_on_the_chart_is_not() {
        let line = with_id(1, object(Geometry::HLine { price: price(15_000) }, style()));
        let mut stage = Stage::new(vec![line]);
        let on = spot(30.0, 15_000);
        stage.frame(on, |p| p.secondary_press = true);
        assert!(stage.layer.claimed_secondary());
        stage.frame(on, |p| {
            p.secondary_release = true;
            p.secondary_click = true;
        });
        assert!(stage.layer.claimed_secondary(), "still held on the frame of the click");
        assert_eq!(
            stage.events(),
            [
                ObjectEvent::Selected(Some(1)),
                ObjectEvent::ContextMenu {
                    id: 1,
                    at: (on.x, on.y)
                }
            ]
        );
        // On the chart: nothing is held.
        let empty = spot(30.0, 12_000);
        stage.layer.set_claimed_secondary(false);
        stage.frame(empty, |p| p.secondary_press = true);
        stage.frame(empty, |p| {
            p.secondary_release = true;
            p.secondary_click = true;
        });
        assert!(!stage.layer.claimed_secondary());
        assert!(stage.events().is_empty());
    }

    #[test]
    fn with_a_tool_picked_a_right_click_is_held_but_opens_no_menu() {
        let mut stage = Stage::new(Vec::new());
        stage.layer.set_tool(Some(DrawTool::Rect));
        let at = spot(30.0, 12_000);
        stage.frame(at, |p| p.secondary_press = true);
        stage.frame(at, |p| {
            p.secondary_release = true;
            p.secondary_click = true;
        });
        assert!(stage.layer.claimed_secondary());
        assert!(stage.events().is_empty());
    }

    #[test]
    fn the_pointer_over_an_object_looks_like_what_it_can_do() {
        let mut stage = Stage::new(vec![
            rect_object(1, false),
            with_id(2, object(Geometry::HLine { price: price(15_000) }, style())),
        ]);
        let over = |stage: &mut Stage, pos: Pos2| stage.frame(pos, |_| {}).cursor;
        assert_eq!(over(&mut stage, spot(40.0, 15_000)), Some(CursorIcon::Grab));
        assert_eq!(
            over(&mut stage, spot(40.0, 13_000)),
            None,
            "over the chart the chart decides"
        );
        stage.layer.select(Some(1));
        // The upper right corner is handle 1, the lower right one handle 2.
        assert_eq!(over(&mut stage, spot(57.5, 16_000)), Some(CursorIcon::ResizeNeSw));
        assert_eq!(over(&mut stage, spot(57.5, 12_000)), Some(CursorIcon::ResizeNwSe));
    }
}
