//! The speech bubble of an explanation: a rounded box with her sentence in it, its tail starting at
//! the edge of her head that faces the box (or of the badge while the figure is hidden), and the
//! buttons that control it.
//!
//! The box is drawn with the painter in a layer of its own. It stands at the top left of the chart,
//! where the newest bars are farthest; over a chart narrower than [`NARROW_CHART`] it stands in front
//! of her chest instead, narrowed to fit between the edge of the window and the strip of drawing
//! tools. It is [`WIDTH`] wide at most, and the sentence is laid out whole before a letter is shown,
//! so that the box does not change while the letters appear: the letters not yet shown are drawn in
//! no colour. A character the embedded font has no glyph for is left out, so that it does not show as
//! a box.
//!
//! Only the box takes the pointer: a click on it goes to the next sentence, and the buttons below the
//! sentence are its controls: ◀ ⏸ ▶ and, a little apart, ⏹. Their signs are painted as shapes of one
//! size, since the embedded fonts have only some of them, and their names show under the pointer. The
//! ⏸ of a sentence that stands still is lit, and pressing it again goes on. The buttons sense clicks
//! without taking the keyboard's focus, so that the space bar still pauses her trading.

use egui::text::{LayoutJob, TextFormat};
use egui::{
    Align2, Area, Color32, Context, FontId, Id, Order, Painter, Pos2, Rect, Response, Sense, Shape, Stroke, Ui, Vec2,
};
use kunlun_trading_app::theme;

use crate::app::ChanApp;
use crate::chan::explain::player::PauseBy;
use crate::explain_stage::{self, Act, Head};
use crate::i18n::{fill, named, ZH};
use crate::layout::DRAW_TOOLS_WIDTH;
use crate::ui::colors::CHAN;

/// Width of the box.
pub const WIDTH: f32 = 360.0;
/// A chart narrower than this does not take the box.
const NARROW_CHART: f32 = 600.0;
/// Room between the box and the edge it stands against.
const MARGIN: f32 = 12.0;
/// Room between the box's edge and what is in it.
const PAD: f32 = 10.0;
/// Size of the sentence's letters.
const FONT_SIZE: f32 = 16.0;
/// The narrowest the box is made to fit a narrow chart.
const WIDTH_MIN: f32 = 220.0;
/// Room left between a box in the left column and the strip of drawing tools.
const STRIP_GAP: f32 = 6.0;
/// Room left between the box and the window's edge.
const EDGE: f32 = 4.0;
/// Height of the row of controls.
const CONTROLS: f32 = 22.0;
/// Width of a button with a sign on it.
const SIGN_WIDTH: f32 = 30.0;
/// Height of the signs.
const SIGN_SIZE: f32 = 10.0;
/// Room between two buttons.
const BUTTON_GAP: f32 = 4.0;
/// Room between the button that ends the explanation and the ones that turn its pages.
const END_GAP: f32 = 16.0;
/// How wide the tail is where it leaves the box.
const TAIL_ROOT: f32 = 24.0;
/// The longest the tail is drawn, from the box's edge.
const TAIL_MAX: f32 = 64.0;
/// The shortest tail that is drawn; a head this near the box needs none.
const TAIL_MIN: f32 = 4.0;
/// How far from a corner of the box the tail's root keeps.
const TAIL_CORNER: f32 = 16.0;
/// The line the sentence has at most is three of these.
const LINES_MAX: usize = 3;

/// What the bubble says.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Kind {
    /// She is thinking how to explain; this many seconds have gone
    Thinking(u64),
    /// She asks whether to put the order form away
    Asking,
    /// A sentence
    Sentence(Sentence),
}

/// A sentence as the bubble shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Sentence {
    /// The whole sentence
    pub text: String,
    /// How many of its characters are shown
    pub shown: usize,
    /// Its number, from 0
    pub index: usize,
    /// How many sentences there are
    pub total: usize,
    /// Why it stands still
    pub paused: Option<PauseBy>,
    /// Whether the explanation is over and the sentence is only held
    pub ended: bool,
    /// Whether a sentence comes before it
    pub can_prev: bool,
}

/// What is to be drawn, read off the stage; `None` when there is no bubble.
fn model_of(app: &ChanApp) -> Option<Kind> {
    let player = &app.explain.player;
    if player.is_preparing() {
        return Some(Kind::Thinking(player.waited_us() / 1_000_000));
    }
    if player.is_asking() {
        return Some(Kind::Asking);
    }
    player.bubble().map(|b| {
        Kind::Sentence(Sentence {
            text: b.text.to_string(),
            shown: b.shown,
            index: b.index,
            total: b.total,
            paused: b.paused,
            ended: b.ended,
            can_prev: b.can_prev,
        })
    })
}

/// A button of words that senses clicks without taking the keyboard's focus; grey and dead when it
/// is not `enabled`.
pub fn word_button(ui: &mut Ui, text: &str, enabled: bool) -> Response {
    let font = FontId::proportional(12.0);
    let color = if enabled {
        ui.visuals().text_color()
    } else {
        theme::HINT
    };
    let galley = ui.painter().layout_no_wrap(text.to_string(), font, color);
    let (rect, response) = ui.allocate_exact_size(
        galley.size() + Vec2::new(12.0, 6.0),
        if enabled { Sense::CLICK } else { Sense::hover() },
    );
    chrome(ui, rect, enabled, response.hovered());
    let at = rect.center() - galley.size() / 2.0;
    ui.painter().galley(at, galley, color);
    response
}

/// The ground of a button of words: a faint box, a little lighter under the pointer; none when it
/// is dead.
fn chrome(ui: &Ui, rect: Rect, enabled: bool, hovered: bool) {
    if !enabled {
        return;
    }
    let widgets = &ui.visuals().widgets;
    let look = if hovered { &widgets.hovered } else { &widgets.inactive };
    ui.painter()
        .rect(rect, 3.0, look.weak_bg_fill, look.bg_stroke, egui::StrokeKind::Inside);
}

/// The characters of `text` the font can draw, as they will be drawn: control characters and line
/// breaks become nothing or a space. With a font set that cannot draw a plain Chinese character the
/// embedded font is not loaded yet, and nothing is left out.
fn drawable(ctx: &Context, text: &str) -> Vec<char> {
    let font = FontId::proportional(FONT_SIZE);
    ctx.fonts_mut(|fonts| {
        let loaded = fonts.has_glyph(&font, '的');
        text.chars()
            .map(|c| if c == '\n' || c == '\t' { ' ' } else { c })
            .filter(|c| !c.is_control() && (!loaded || c.is_whitespace() || fonts.has_glyph(&font, *c)))
            .collect()
    })
}

/// How many of the characters [`drawable`] kept lie in the first `shown` characters of `text`.
fn shown_of(kept: &[char], text: &str, shown: usize) -> usize {
    // The kept characters are the text's characters in order, so the count is the number of the
    // text's first `shown` characters that were kept.
    let mut at = 0;
    let mut count = 0;
    for (i, c) in text.chars().enumerate() {
        let c = if c == '\n' || c == '\t' { ' ' } else { c };
        if at < kept.len() && kept[at] == c {
            at += 1;
            if i < shown {
                count += 1;
            }
        }
    }
    count
}

/// Where the strip of drawing tools beside the chart `chart` begins, less the room left to it.
fn strip_left(chart: Rect) -> f32 {
    chart.left() - DRAW_TOOLS_WIDTH - STRIP_GAP
}

/// How wide the box is over a chart: [`WIDTH`], or less over a narrow chart, whose box stands in the
/// left column and has to leave the strip of drawing tools beside the chart free.
fn width_of(chart: Option<Rect>) -> f32 {
    match chart {
        Some(c) if c.width() < NARROW_CHART => (strip_left(c) - EDGE).clamp(WIDTH_MIN, WIDTH),
        _ => WIDTH,
    }
}

/// The sentence laid out for the box: all of it, wrapped at the box's inner width `width`, the
/// letters not yet shown with no colour at all.
fn sentence_job(kept: &[char], shown: usize, color: Color32, width: f32) -> LayoutJob {
    let shown = shown.min(kept.len());
    let head: String = kept[..shown].iter().collect();
    let tail: String = kept[shown..].iter().collect();
    let mut job = LayoutJob::default();
    job.wrap.max_width = width - 2.0 * PAD;
    let font = FontId::proportional(FONT_SIZE);
    for (text, color) in [(head, color), (tail, Color32::TRANSPARENT)] {
        if !text.is_empty() {
            job.append(
                &text,
                0.0,
                TextFormat {
                    font_id: font.clone(),
                    color,
                    ..TextFormat::default()
                },
            );
        }
    }
    job
}

/// Where a box `size` big stands: at the top left of the chart, or in front of her chest when the
/// chart is narrower than [`NARROW_CHART`] or unknown, there left of the strip of drawing tools;
/// always inside `screen`.
fn place(size: Vec2, screen: Rect, chart: Option<Rect>, chest: Option<Pos2>) -> Rect {
    let corner = |c: Rect| c.left_top() + Vec2::splat(MARGIN);
    let mut right_limit = screen.right() - 4.0;
    let min = match (chart, chest) {
        (Some(c), _) if c.width() >= NARROW_CHART => corner(c),
        (c, Some(p)) => {
            if let Some(c) = c {
                right_limit = right_limit.min(strip_left(c));
            }
            Pos2::new(p.x - size.x / 2.0, p.y)
        }
        (Some(c), None) => corner(c),
        (None, None) => screen.left_top() + Vec2::splat(MARGIN),
    };
    let x = min.x.min(right_limit - size.x).clamp(
        screen.left() + 4.0,
        (screen.right() - size.x - 4.0).max(screen.left() + 4.0),
    );
    let y = min.y.clamp(
        screen.top() + 4.0,
        (screen.bottom() - size.y - 4.0).max(screen.top() + 4.0),
    );
    Rect::from_min_size(Pos2::new(x, y), size)
}

/// The tail: a triangle whose tip is on the edge of `head` that faces the box, rooted at the box's
/// edge where the line from the tip to the box's middle leaves it, [`TAIL_ROOT`] wide. When the head
/// is farther than [`TAIL_MAX`] it is shortened, so that it points at her and does not reach her.
/// None when the head is in the box or touches it.
fn tail(body: Rect, head: &Head) -> Option<[Pos2; 3]> {
    let edge = head.edge_toward(body.center());
    if body.contains(edge) {
        return None;
    }
    let out = edge - body.center();
    let half = body.size() / 2.0;
    let across_x = half.x / out.x.abs().max(f32::EPSILON);
    let across_y = half.y / out.y.abs().max(f32::EPSILON);
    let vertical_side = across_x <= across_y;
    let reach = body.center() + out * across_x.min(across_y);
    let (root, along) = if vertical_side {
        let y = reach.y.clamp(body.top() + TAIL_CORNER, body.bottom() - TAIL_CORNER);
        (Pos2::new(reach.x, y), Vec2::new(0.0, TAIL_ROOT / 2.0))
    } else {
        let x = reach.x.clamp(body.left() + TAIL_CORNER, body.right() - TAIL_CORNER);
        (Pos2::new(x, reach.y), Vec2::new(TAIL_ROOT / 2.0, 0.0))
    };
    let to_edge = edge - root;
    let length = to_edge.length();
    if length < TAIL_MIN {
        return None;
    }
    let tip = root + to_edge / length * length.min(TAIL_MAX);
    Some([root + along, root - along, tip])
}

/// What drawing the bubble found out.
#[derive(Debug, Default)]
struct Outcome {
    /// What the player asked for
    pub act: Option<Act>,
    /// Where the box stands
    pub rect: Option<Rect>,
}

/// A sign painted on a button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sign {
    /// ◀
    Back,
    /// ⏸
    Pause,
    /// ▶
    Forward,
    /// ⏹
    Stop,
}

impl Sign {
    /// Paints the sign [`SIGN_SIZE`] high around `center`.
    fn paint(self, painter: &Painter, center: Pos2, color: Color32) {
        let half = SIGN_SIZE / 2.0;
        // A triangle as wide as it is high, its middle a little off its tip.
        let triangle = |tip: f32| {
            let points = vec![
                center + Vec2::new(half * tip, 0.0),
                center + Vec2::new(-half * tip, half),
                center + Vec2::new(-half * tip, -half),
            ];
            painter.add(Shape::convex_polygon(points, color, Stroke::NONE));
        };
        match self {
            Sign::Back => triangle(-1.0),
            Sign::Forward => triangle(1.0),
            Sign::Pause => {
                for side in [-1.0, 1.0] {
                    let bar = Rect::from_center_size(
                        center + Vec2::new(side * SIGN_SIZE * 0.28, 0.0),
                        Vec2::new(SIGN_SIZE * 0.3, SIGN_SIZE),
                    );
                    painter.rect_filled(bar, 0.5, color);
                }
            }
            Sign::Stop => {
                let square = Rect::from_center_size(center, Vec2::splat(SIGN_SIZE * 0.92));
                painter.rect_filled(square, 1.0, color);
            }
        }
    }
}

/// A button of the bubble.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Control {
    /// What it is called: written on it, or shown under the pointer when it has a sign
    name: &'static str,
    /// What a click asks for
    act: Act,
    /// Whether it can be used
    enabled: bool,
    /// The sign on it, in place of its name
    sign: Option<Sign>,
    /// Whether it is lit: what it did is on
    lit: bool,
}

impl Control {
    fn word(name: &'static str, act: Act) -> Control {
        Control {
            name,
            act,
            enabled: true,
            sign: None,
            lit: false,
        }
    }

    fn sign(sign: Sign, name: &'static str, act: Act, enabled: bool) -> Control {
        Control {
            name,
            act,
            enabled,
            sign: Some(sign),
            lit: false,
        }
    }
}

/// The buttons of the bubble `kind`, from left to right.
fn controls(kind: &Kind) -> Vec<Control> {
    let end = Control::sign(Sign::Stop, ZH.explain_end, Act::End, true);
    match kind {
        Kind::Thinking(_) => vec![end],
        Kind::Asking => vec![
            Control::word(ZH.explain_ask_go, Act::Yes),
            Control::word(ZH.explain_ask_cancel, Act::No),
        ],
        Kind::Sentence(s) => {
            let live = !s.ended;
            let paused = s.paused.is_some();
            let pause = if paused { ZH.explain_resume } else { ZH.explain_pause };
            vec![
                Control::sign(Sign::Back, ZH.explain_prev, Act::Prev, live && s.can_prev),
                Control {
                    lit: paused,
                    ..Control::sign(Sign::Pause, pause, Act::Toggle, live)
                },
                Control::sign(Sign::Forward, ZH.explain_next, Act::Next, live),
                end,
            ]
        }
    }
}

/// The layer of the bubble.
fn layer_id() -> Id {
    Id::new("kc_speech")
}

/// The id of the button that asks for `act`.
pub fn control_id(act: Act) -> Id {
    layer_id().with(("control", act))
}

/// Draws the buttons from `left` at the height `y` and returns what a click on one asks for.
fn show_controls(ui: &Ui, controls: &[Control], left: f32, y: f32) -> Option<Act> {
    let painter = ui.painter();
    let ink = ui.visuals().text_color();
    let font = FontId::proportional(12.0);
    let mut asked = None;
    let mut x = left;
    for (index, control) in controls.iter().enumerate() {
        if index > 0 {
            x += if control.act == Act::End { END_GAP } else { BUTTON_GAP };
        }
        let width = match control.sign {
            Some(_) => SIGN_WIDTH,
            None => {
                painter
                    .layout_no_wrap(control.name.to_string(), font.clone(), ink)
                    .size()
                    .x
                    + 12.0
            }
        };
        let rect = Rect::from_min_size(Pos2::new(x, y), Vec2::new(width, CONTROLS - 2.0));
        x += width;
        let sense = if control.enabled { Sense::CLICK } else { Sense::hover() };
        let hit = ui.interact(rect, control_id(control.act), sense);
        chrome(ui, rect, control.enabled, hit.hovered());
        let color = if control.lit {
            painter.rect_filled(rect, 3.0, CHAN);
            ui.visuals().extreme_bg_color
        } else if control.enabled {
            ui.visuals().strong_text_color()
        } else {
            theme::HINT.gamma_multiply(0.6)
        };
        if control.enabled && hit.clicked() {
            asked = Some(control.act);
        }
        match control.sign {
            Some(sign) => {
                sign.paint(painter, rect.center(), color);
                hit.on_hover_text(control.name);
            }
            None => {
                painter.text(rect.center(), Align2::CENTER_CENTER, control.name, font.clone(), color);
            }
        }
    }
    asked
}

/// The words of the bubble: the sentence, or what stands in its place.
fn words_of(kind: &Kind) -> String {
    match kind {
        Kind::Thinking(_) => named(ZH.explain_thinking).into_owned(),
        Kind::Asking => named(ZH.explain_ask).into_owned(),
        Kind::Sentence(s) => s.text.clone(),
    }
}

fn paint_tail(painter: &Painter, body: Rect, head: Option<&Head>, fill: Color32, stroke: Stroke) {
    let Some(points) = head.and_then(|h| tail(body, h)) else {
        return;
    };
    painter.add(Shape::convex_polygon(points.to_vec(), fill, stroke));
    // The tail's base is open into the box: its stroke is covered by a line of the box's colour.
    painter.line_segment([points[0], points[1]], Stroke::new(stroke.width + 0.5, fill));
}

/// Draws the bubble for `kind` in a layer of its own and says what the player did with it.
fn draw(ctx: &Context, kind: &Kind, spots: &crate::explain_stage::Spots) -> Outcome {
    let words = words_of(kind);
    let kept = drawable(ctx, &words);
    let shown = match kind {
        Kind::Sentence(s) => shown_of(&kept, &s.text, s.shown),
        _ => kept.len(),
    };
    let visuals = ctx.style().visuals.clone();
    let bright = visuals.strong_text_color();
    let width = width_of(spots.chart);
    let job = sentence_job(&kept, shown, bright, width);
    let galley = ctx.fonts_mut(|f| f.layout_job(job));
    let line_height = ctx.fonts_mut(|f| f.row_height(&FontId::proportional(FONT_SIZE)));
    let text_height = galley
        .size()
        .y
        .min(line_height * LINES_MAX as f32 + 4.0)
        .max(line_height);
    let note = match kind {
        Kind::Sentence(s) if matches!(s.paused, Some(by) if by != PauseBy::Player) => Some(ZH.explain_paused),
        _ => None,
    };
    let note_height = if note.is_some() { 16.0 } else { 0.0 };
    let size = Vec2::new(width, PAD + text_height + note_height + 6.0 + CONTROLS + PAD * 0.6);
    let screen = ctx.content_rect();
    let body = place(size, screen, spots.chart, spots.chest);
    let mut outcome = Outcome {
        rect: Some(body),
        ..Outcome::default()
    };
    let controls = controls(kind);
    let head = spots.head;
    Area::new(layer_id())
        .order(Order::Foreground)
        .fixed_pos(body.min)
        .sense(Sense::hover())
        .show(ctx, |ui| {
            let (rect, response) = ui.allocate_exact_size(size, Sense::CLICK);
            let painter = ui.painter();
            let stroke = Stroke::new(1.5_f32, CHAN);
            let fill_color = visuals.window_fill;
            painter.rect(rect, 10.0, fill_color, stroke, egui::StrokeKind::Inside);
            paint_tail(painter, rect, head.as_ref(), fill_color, stroke);
            painter.galley(rect.min + Vec2::splat(PAD), galley.clone(), bright);
            let mut y = rect.top() + PAD + text_height;
            if let Some(note) = note {
                painter.text(
                    Pos2::new(rect.left() + PAD, y + 8.0),
                    Align2::LEFT_CENTER,
                    note,
                    FontId::proportional(12.0),
                    theme::HINT,
                );
                y += note_height;
            }
            y += 6.0;
            outcome.act = show_controls(ui, &controls, rect.left() + PAD, y);
            if let Kind::Sentence(s) = kind {
                let count = fill(ZH.explain_count, &[&(s.index + 1).to_string(), &s.total.to_string()]);
                painter.text(
                    Pos2::new(rect.right() - PAD, y + (CONTROLS - 2.0) / 2.0),
                    Align2::RIGHT_CENTER,
                    count,
                    FontId::proportional(12.0),
                    theme::HINT,
                );
            }
            if let Kind::Thinking(seconds) = kind {
                let waited = fill(ZH.explain_waiting, &[&seconds.to_string()]);
                painter.text(
                    Pos2::new(rect.right() - PAD, y + (CONTROLS - 2.0) / 2.0),
                    Align2::RIGHT_CENTER,
                    waited,
                    FontId::proportional(12.0),
                    theme::HINT,
                );
            }
            if response.clicked() && outcome.act.is_none() && matches!(kind, Kind::Sentence(s) if !s.ended) {
                outcome.act = Some(Act::Next);
            }
        });
    outcome
}

/// Shows the bubble while there is one, and does what the player asked of it.
pub fn show(app: &mut ChanApp, ctx: &Context) {
    let Some(kind) = model_of(app) else {
        app.explain.bubble = None;
        return;
    };
    let spots = app.explain.spots();
    let outcome = draw(ctx, &kind, &spots);
    app.explain.bubble = outcome.rect;
    if let Some(act) = outcome.act {
        explain_stage::act(app, act);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen() -> Rect {
        Rect::from_min_size(Pos2::ZERO, Vec2::new(1735.0, 920.0))
    }

    fn chart(width: f32) -> Rect {
        Rect::from_min_size(Pos2::new(400.0, 120.0), Vec2::new(width, 500.0))
    }

    #[test]
    fn the_box_stands_at_the_top_left_of_a_wide_chart_and_in_front_of_her_chest_over_a_narrow_one() {
        let size = Vec2::new(WIDTH, 100.0);
        let chest = Some(Pos2::new(220.0, 300.0));
        let wide = place(size, screen(), Some(chart(900.0)), chest);
        assert_eq!(wide.min, Pos2::new(412.0, 132.0));
        let edge = place(size, screen(), Some(chart(NARROW_CHART)), chest);
        assert_eq!(edge.min, Pos2::new(412.0, 132.0), "600 is wide enough");
        // Over a narrow chart it stands before her chest and never reaches the strip of drawing tools
        // that lies left of the chart.
        let narrow = Rect::from_min_size(Pos2::new(640.0, 120.0), Vec2::new(NARROW_CHART - 1.0, 500.0));
        let strip = narrow.left() - DRAW_TOOLS_WIDTH;
        let fitted = Vec2::new(width_of(Some(narrow)), 100.0);
        let at = place(fitted, screen(), Some(narrow), chest);
        assert_eq!(at.min.y, 300.0);
        assert!(at.right() <= strip, "{at:?} {strip}");
        assert_eq!(at.center().x, 220.0, "before her chest while it fits");
        let far = place(fitted, screen(), Some(narrow), Some(Pos2::new(620.0, 300.0)));
        assert!(far.right() <= strip, "pushed back from the strip: {far:?}");
        // In a window as narrow as the shipped one's left column the box fills the column.
        let close = Rect::from_min_size(Pos2::new(400.0, 120.0), Vec2::new(400.0, 500.0));
        let fitted = Vec2::new(width_of(Some(close)), 100.0);
        let at = place(fitted, screen(), Some(close), chest);
        assert!(
            at.right() <= close.left() - DRAW_TOOLS_WIDTH && at.left() >= 4.0,
            "{at:?}"
        );
        // Without a chest it falls back to the chart's corner, and to the screen's with no chart.
        assert_eq!(
            place(size, screen(), Some(chart(300.0)), None).min,
            Pos2::new(412.0, 132.0)
        );
        assert_eq!(place(size, screen(), None, None).min, Pos2::new(12.0, 12.0));
    }

    #[test]
    fn the_box_is_narrowed_to_leave_the_strip_of_drawing_tools_free_over_a_narrow_chart_only() {
        assert_eq!(width_of(None), WIDTH);
        assert_eq!(width_of(Some(chart(900.0))), WIDTH);
        assert_eq!(width_of(Some(chart(NARROW_CHART))), WIDTH);
        // The chart of a window the size of the shipped one starts at 370: the box is 328 wide.
        let narrow = Rect::from_min_size(Pos2::new(370.0, 100.0), Vec2::new(400.0, 500.0));
        let w = width_of(Some(narrow));
        assert!((WIDTH_MIN..WIDTH).contains(&w), "{w}");
        assert!(EDGE + w <= narrow.left() - DRAW_TOOLS_WIDTH, "{w}");
        // A chart that leaves no room still gets a box that can be read.
        let squeezed = Rect::from_min_size(Pos2::new(100.0, 100.0), Vec2::new(300.0, 500.0));
        assert_eq!(width_of(Some(squeezed)), WIDTH_MIN);
    }

    #[test]
    fn the_box_never_leaves_the_screen() {
        let size = Vec2::new(WIDTH, 100.0);
        let low = place(size, screen(), None, Some(Pos2::new(10.0, 900.0)));
        assert!(screen().contains_rect(low), "{low:?}");
        assert_eq!(low.min.x, 4.0);
        let right = place(size, screen(), None, Some(Pos2::new(1700.0, 100.0)));
        assert!(screen().contains_rect(right), "{right:?}");
        let tiny = Rect::from_min_size(Pos2::ZERO, Vec2::new(200.0, 80.0));
        assert_eq!(
            place(size, tiny, None, None).min,
            Pos2::new(4.0, 4.0),
            "a screen too small keeps the corner"
        );
    }

    fn head_at(x: f32, y: f32) -> Head {
        Head {
            center: Pos2::new(x, y),
            radii: Vec2::new(60.0, 70.0),
        }
    }

    #[test]
    fn the_tail_starts_at_the_edge_of_the_head_that_faces_the_box() {
        let body = Rect::from_min_size(Pos2::new(400.0, 40.0), Vec2::new(WIDTH, 100.0));
        // A head close to the box: the tail runs from the box's left edge to the head's right edge.
        let head = head_at(330.0, 90.0);
        let near = tail(body, &head).expect("a tail");
        assert_eq!(near[0].x, 400.0, "rooted on the box's left edge");
        assert_eq!(near[1].x, 400.0);
        assert!((near[0].y - near[1].y).abs() - TAIL_ROOT < 1e-3, "{near:?}");
        let edge = head.edge_toward(body.center());
        assert!(edge.x > head.center.x + 50.0, "the side that faces the box: {edge:?}");
        assert!(
            (near[2] - edge).length() < 1.0,
            "the tip is on the head's edge: {near:?}"
        );
        // The tip is not inside the head, as the middle of her hair is.
        let d = near[2] - head.center;
        assert!((d.x / 60.0).powi(2) + (d.y / 70.0).powi(2) >= 0.99);
    }

    #[test]
    fn a_head_far_from_the_box_gets_a_short_tail_that_points_at_it() {
        let body = Rect::from_min_size(Pos2::new(400.0, 40.0), Vec2::new(WIDTH, 100.0));
        let head = head_at(120.0, 110.0);
        let far = tail(body, &head).expect("a tail");
        let root = (far[0] + far[1].to_vec2()).to_vec2() / 2.0;
        let length = (far[2].to_vec2() - root).length();
        assert!((length - TAIL_MAX).abs() < 0.5, "{length}");
        assert!(
            far[2].x < body.left() && far[2].x > head.center.x + 60.0,
            "short of the head: {far:?}"
        );
        // The root is wider than the tail is thick at any other point and stays off the corners.
        assert!((far[0] - far[1]).length() >= TAIL_ROOT - 0.01);
        assert!(far[0].y >= body.top() + TAIL_CORNER - 0.01 && far[0].y <= body.bottom() - TAIL_CORNER + 0.01);
    }

    #[test]
    fn a_box_below_the_head_has_its_tail_at_the_head_s_lower_edge_and_a_head_in_the_box_has_none() {
        let body = Rect::from_min_size(Pos2::new(40.0, 320.0), Vec2::new(300.0, 100.0));
        let head = head_at(190.0, 130.0);
        let below = tail(body, &head).expect("a tail");
        assert_eq!(below[0].y, 320.0, "rooted on the box's top edge");
        assert!(below[2].y > head.center.y + 60.0, "{below:?}");
        assert!(below[2].y < body.top());
        // A head that touches or lies in the box needs no tail.
        assert_eq!(tail(body, &head_at(190.0, 340.0)), None);
        assert_eq!(
            tail(body, &head_at(190.0, 250.0)),
            None,
            "the edge is within the length of a tail"
        );
    }

    #[test]
    fn the_badge_of_a_hidden_figure_is_pointed_at_on_its_upper_right_rim() {
        let badge = Head {
            center: Pos2::new(170.0, 520.0),
            radii: Vec2::splat(64.0),
        };
        let body = Rect::from_min_size(Pos2::new(383.0, 60.0), Vec2::new(WIDTH, 100.0));
        let rim = badge.edge_toward(body.center());
        assert!(
            rim.x > badge.center.x + 30.0 && rim.y < badge.center.y - 30.0,
            "{rim:?}"
        );
        let on_rim = ((rim - badge.center).length() - 64.0).abs();
        assert!(on_rim < 0.01, "{on_rim}");
        // The box is above and to the right of the badge: the tail leaves its lower edge.
        let t = tail(body, &badge).expect("a tail");
        assert_eq!((t[0].y, t[1].y), (body.bottom(), body.bottom()), "{t:?}");
        assert!(t[2].y > body.bottom() && t[2].x < t[0].x, "{t:?}");
        assert_eq!(badge.edge_toward(badge.center), badge.center);
    }

    #[test]
    fn the_sentence_is_laid_out_whole_and_the_letters_not_yet_shown_have_no_colour() {
        let kept: Vec<char> = "昨天的控制点在24.84".chars().collect();
        let ink = Color32::WHITE;
        let none = sentence_job(&kept, 0, ink, WIDTH);
        let some = sentence_job(&kept, 4, ink, WIDTH);
        let all = sentence_job(&kept, 99, ink, WIDTH);
        for job in [&none, &some, &all] {
            assert_eq!(job.text, kept.iter().collect::<String>(), "the text is whole");
            assert_eq!(job.wrap.max_width, WIDTH - 2.0 * PAD);
        }
        assert_eq!(sentence_job(&kept, 0, ink, 300.0).wrap.max_width, 300.0 - 2.0 * PAD);
        assert_eq!(none.sections.len(), 1);
        assert_eq!(none.sections[0].format.color, Color32::TRANSPARENT);
        assert_eq!(some.sections.len(), 2);
        assert_eq!(some.sections[0].format.color, ink);
        assert_eq!(some.sections[1].format.color, Color32::TRANSPARENT);
        assert_eq!(all.sections.len(), 1);
        assert_eq!(all.sections[0].format.color, ink);
        assert_eq!(all.sections[0].format.font_id.size, 16.0, "the size of a sentence");
    }

    #[test]
    fn the_letters_shown_count_only_the_ones_that_were_kept() {
        let text = "甲乙丙丁";
        let kept: Vec<char> = "甲丙丁".chars().collect();
        assert_eq!(shown_of(&kept, text, 0), 0);
        assert_eq!(shown_of(&kept, text, 2), 1, "the second was left out");
        assert_eq!(shown_of(&kept, text, 3), 2);
        assert_eq!(shown_of(&kept, text, 99), 3);
        let all: Vec<char> = text.chars().collect();
        assert_eq!(shown_of(&all, text, 4), 4);
    }

    #[test]
    fn the_controls_follow_what_the_bubble_is() {
        let sentence = |paused: Option<PauseBy>, ended: bool, can_prev: bool| {
            Kind::Sentence(Sentence {
                text: "一句。".into(),
                shown: 3,
                index: 1,
                total: 4,
                paused,
                ended,
                can_prev,
            })
        };
        let names = |k: &Kind| controls(k).iter().map(|c| c.name).collect::<Vec<_>>();
        let talking = controls(&sentence(None, false, true));
        assert_eq!(
            talking.iter().map(|c| c.sign).collect::<Vec<_>>(),
            [
                Some(Sign::Back),
                Some(Sign::Pause),
                Some(Sign::Forward),
                Some(Sign::Stop)
            ]
        );
        assert_eq!(
            names(&sentence(None, false, true)),
            ["上一句", "停一下", "下一句", "结束"]
        );
        assert!(talking.iter().all(|c| c.enabled && !c.lit));
        // Standing still the same sign is lit and goes on; the sign of the next sentence is not used
        // for it.
        let still = controls(&sentence(Some(PauseBy::Player), false, true));
        assert_eq!((still[1].sign, still[1].name), (Some(Sign::Pause), "继续"));
        assert_eq!(
            still.iter().map(|c| c.lit).collect::<Vec<_>>(),
            [false, true, false, false]
        );
        let first = controls(&sentence(None, false, false));
        assert!(!first[0].enabled, "no sentence before the first");
        let held = controls(&sentence(None, true, true));
        assert_eq!(
            held.iter().map(|c| c.enabled).collect::<Vec<_>>(),
            [false, false, false, true]
        );
        assert_eq!(names(&Kind::Asking), ["开始", "取消"]);
        assert!(controls(&Kind::Asking).iter().all(|c| c.sign.is_none()));
        assert_eq!(names(&Kind::Thinking(3)), ["结束"]);
    }

    #[test]
    fn a_character_the_font_cannot_draw_is_left_out_but_only_once_the_font_is_loaded() {
        let ctx = Context::default();
        let mut kept = Vec::new();
        // The default fonts of a bare context have no Chinese: nothing is left out.
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            kept = drawable(ctx, "看这里\n好\u{7}");
        });
        assert_eq!(kept.iter().collect::<String>(), "看这里 好");
    }
}
