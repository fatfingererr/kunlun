//! The properties window of a drawing: on one page the name, the description, the look and the
//! switches, and under them what its kind has, the points, the extensions of a trend line, the fill
//! of a rectangle, the words of a text, the way an arrow points.
//!
//! The two points of a trend line or a rectangle are called the start and the end; the start is the
//! earlier one, whichever of them was drawn first.
//!
//! The window edits a draft. While the draft differs from the drawing the chart shows the draft in
//! its place; "确定" applies it and closes, "应用" applies it and stays, "取消", Escape and the
//! window's close button drop it. A text the player has just drawn opens its window with the words
//! to be typed, and dropping that window removes the text again. Only one window is open at a time;
//! opening another replaces it.
//!
//! The window follows the drawing: one that was deleted meanwhile can only be closed; one that
//! changed (moved on the chart, say) is read again while the draft is untouched, and with an edited
//! draft the window offers to read it again before anything can be applied. Fields of a locked
//! drawing cannot be edited, only its lock can be switched. Times are typed as Shanghai time and
//! settle on the end of the 5-minute bar they fall in; prices settle on the market's 0.01 grid.
//! Words the embedded font cannot show are counted and warned about, and kept as they are.

use chrono::{DateTime, NaiveDateTime};
use egui::{Color32, Context, FontId, Id, Ui};
use kunlun_client::Price;
use kunlun_trading_app::model::chart::{tick_price, DaysAxis, Placement, SnapReason};
use kunlun_trading_app::model::chart_objects::{
    Anchor, ArrowDir, ChartObject, Geometry, LineStyle, ObjectStyle, TextAlign, DEFAULT_TEXT_SIZE, MAX_WIDTH,
};
use kunlun_trading_app::model::input::CNA_PRICE_SCALE;
use kunlun_trading_app::theme;

use crate::app::ChanApp;
use crate::chan::drawings::{
    dir_name, Actor, Drawing, DrawingCommand, DrawingPatch, DESCRIPTION_MAX, NAME_MAX, TEXT_MAX, TEXT_SIZES,
};
use crate::i18n::ZH;
use crate::ui::colors::{SWATCHES, SWATCH_ROW};
use crate::ui::draw_flyouts::Flyout;
use crate::ui::draw_tools::StripButton;
use crate::ui::drawing_delete::DeleteScope;

/// What the panels of the drawings keep between frames: the open properties window, the menu a
/// right click on the chart asked for, whether the list is folded, the choice
/// of what to delete and the question that follows it, the panel open beside the strip, the way the
/// arrow tool points, where the colour picker stands, and where the strip's buttons are.
#[derive(Default)]
pub struct DrawingUi {
    pub(crate) dialog: Option<Dialog>,
    pub(crate) menu: Option<(u64, (f32, f32))>,
    pub(crate) list_folded: bool,
    /// The explanations whose drawings the list has folded
    pub(crate) folded_groups: std::collections::BTreeSet<u64>,
    pub(crate) delete_menu: Option<(f32, f32)>,
    pub(crate) confirm: Option<DeleteScope>,
    pub(crate) flyout: Option<Flyout>,
    pub(crate) arrow: ArrowDir,
    pub(crate) picked: Option<egui::ecolor::HsvaGamma>,
    pub(crate) strip: Vec<(StripButton, egui::Rect)>,
    /// The account the window and the menu belong to
    pub(crate) account: Option<String>,
}

impl DrawingUi {
    /// Whether the properties window is open.
    pub fn dialog_open(&self) -> bool {
        self.dialog.is_some()
    }

    /// The drawing the properties window is for.
    pub fn dialog_drawing(&self) -> Option<u64> {
        self.dialog.as_ref().map(|d| d.id)
    }

    /// Whether the menu of a drawing is open.
    pub fn menu_open(&self) -> bool {
        self.menu.is_some()
    }

    /// Whether the list of the drawings is folded to its title row.
    pub fn list_folded(&self) -> bool {
        self.list_folded
    }

    /// Whether the choice of what to delete is open.
    pub fn delete_menu_open(&self) -> bool {
        self.delete_menu.is_some()
    }

    /// What the player was asked to confirm deleting, if a question is open.
    pub fn delete_confirm(&self) -> Option<DeleteScope> {
        self.confirm
    }

    /// The panel open beside the strip.
    pub fn flyout(&self) -> Option<Flyout> {
        self.flyout
    }

    /// Where `button` of the strip was drawn in the last frame, in screen points.
    pub fn strip_button(&self, button: StripButton) -> Option<egui::Rect> {
        self.strip.iter().find(|(b, _)| *b == button).map(|(_, r)| *r)
    }
}

/// A point as typed: a time and a price.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct PointDraft {
    time: String,
    price: String,
}

/// What the fields of the window hold.
#[derive(Debug, Clone, PartialEq)]
struct Draft {
    name: String,
    description: String,
    show_description: bool,
    color: [u8; 4],
    width: u8,
    line: LineStyle,
    background: bool,
    locked: bool,
    visible: bool,
    show_price: bool,
    fill: bool,
    /// Opacity of the fill, in percent
    opacity: u8,
    /// The only point, or the start of a shape with two
    a: PointDraft,
    /// The end of a shape with two points
    b: PointDraft,
    /// Whether the start is the second point of the drawing's shape, being the earlier one
    flipped: bool,
    ray_left: bool,
    ray_right: bool,
    text: String,
    size: u8,
    align: TextAlign,
    boxed: bool,
    dir: ArrowDir,
}

/// The open window.
pub struct Dialog {
    id: u64,
    is_new: bool,
    /// The `updated_us` of the drawing the draft was made from
    base: u64,
    /// The draft as it was made from the drawing: what "untouched" means
    snapshot: Draft,
    draft: Draft,
    focus_text: bool,
    error: Option<&'static str>,
}

/// What the player asked of the window in a frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ask {
    Ok,
    Apply,
    Cancel,
    Reload,
}

fn percent(alpha: u8) -> u8 {
    u8::try_from((u32::from(alpha) * 100 + 127) / 255).unwrap_or(100)
}

fn alpha(percent: u8) -> u8 {
    u8::try_from((u32::from(percent.min(100)) * 255 + 50) / 100).unwrap_or(255)
}

/// Shanghai is a fixed 8 hours ahead of UTC all year.
const SHANGHAI_SECS: i64 = 8 * 3600;
/// The length of a bar in seconds.
const BAR_SECS: i64 = 300;

/// A time as the fields show it: Shanghai time to the minute.
pub fn format_time(time_us: i64) -> String {
    DateTime::from_timestamp(time_us.div_euclid(1_000_000) + SHANGHAI_SECS, 0)
        .map(|d| d.naive_utc().format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_default()
}

/// The time a field holds, as the end of the 5-minute bar it falls in; `None` when the text is not
/// a date and a time.
pub fn parse_time(text: &str) -> Option<i64> {
    let t = text.trim();
    let local = NaiveDateTime::parse_from_str(t, "%Y-%m-%d %H:%M")
        .or_else(|_| NaiveDateTime::parse_from_str(t, "%Y-%m-%d %H:%M:%S"))
        .ok()?;
    let secs = local.and_utc().timestamp() - SHANGHAI_SECS;
    let end = (secs + BAR_SECS - 1).div_euclid(BAR_SECS) * BAR_SECS;
    end.checked_mul(1_000_000)
}

/// The price a field holds, on the market's grid; `None` when the text is not a positive number.
pub fn parse_price(text: &str) -> Option<Price> {
    let value: f64 = text.trim().parse().ok()?;
    if !value.is_finite() || value <= 0.0 {
        return None;
    }
    tick_price(value, CNA_PRICE_SCALE)
}

fn point_draft(time_us: i64, price: Price) -> PointDraft {
    PointDraft {
        time: format_time(time_us),
        price: price.to_string(),
    }
}

impl Draft {
    /// Puts the points of a shape with two into the fields, the earlier one as the start.
    fn set_points(&mut self, a: &Anchor, b: &Anchor) {
        self.flipped = a.time_us > b.time_us;
        let (start, end) = if self.flipped { (b, a) } else { (a, b) };
        self.a = point_draft(start.time_us, start.price);
        self.b = point_draft(end.time_us, end.price);
    }

    /// The draft of `d`.
    fn of(d: &Drawing) -> Draft {
        let mut draft = Draft {
            name: d.name.clone(),
            description: d.description.clone(),
            show_description: d.show_description,
            color: d.style.rgba,
            width: d.style.width,
            line: d.style.line,
            background: d.style.background,
            locked: d.locked,
            visible: !d.hidden,
            show_price: d.show_price,
            fill: d.style.fill,
            opacity: percent(d.style.fill_alpha),
            a: PointDraft::default(),
            b: PointDraft::default(),
            flipped: false,
            ray_left: false,
            ray_right: false,
            text: String::new(),
            size: DEFAULT_TEXT_SIZE,
            align: TextAlign::default(),
            boxed: false,
            dir: ArrowDir::default(),
        };
        match &d.shape {
            Geometry::HLine { price } => draft.a.price = price.to_string(),
            Geometry::VLine { time_us } => draft.a.time = format_time(*time_us),
            Geometry::Trend {
                a,
                b,
                ray_left,
                ray_right,
            } => {
                draft.set_points(a, b);
                draft.ray_left = *ray_left;
                draft.ray_right = *ray_right;
            }
            Geometry::Rect { a, b } => draft.set_points(a, b),
            Geometry::Text {
                at,
                text,
                size,
                align,
                boxed,
            } => {
                draft.a = point_draft(at.time_us, at.price);
                draft.text = text.clone();
                draft.size = *size;
                draft.align = *align;
                draft.boxed = *boxed;
            }
            Geometry::Arrow { at, dir } => {
                draft.a = point_draft(at.time_us, at.price);
                draft.dir = *dir;
            }
        }
        draft
    }

    /// The look the draft describes.
    fn style(&self) -> ObjectStyle {
        ObjectStyle {
            rgba: self.color,
            width: self.width.clamp(1, MAX_WIDTH),
            line: self.line,
            fill: self.fill,
            fill_alpha: alpha(self.opacity),
            background: self.background,
        }
    }

    /// The shape the draft describes, of the same kind as `like`; `None` while a time or a price
    /// is not readable.
    fn geometry(&self, like: &Geometry) -> Option<Geometry> {
        let anchor = |p: &PointDraft| {
            Some(Anchor {
                time_us: parse_time(&p.time)?,
                price: parse_price(&p.price)?,
            })
        };
        let points = || {
            let (start, end) = (anchor(&self.a)?, anchor(&self.b)?);
            Some(if self.flipped { (end, start) } else { (start, end) })
        };
        Some(match like {
            Geometry::HLine { .. } => Geometry::HLine {
                price: parse_price(&self.a.price)?,
            },
            Geometry::VLine { .. } => Geometry::VLine {
                time_us: parse_time(&self.a.time)?,
            },
            Geometry::Trend { .. } => {
                let (a, b) = points()?;
                Geometry::Trend {
                    a,
                    b,
                    ray_left: self.ray_left,
                    ray_right: self.ray_right,
                }
            }
            Geometry::Rect { .. } => {
                let (a, b) = points()?;
                Geometry::Rect { a, b }
            }
            Geometry::Text { .. } => Geometry::Text {
                at: anchor(&self.a)?,
                text: self.text.clone(),
                size: self.size.clamp(TEXT_SIZES.0, TEXT_SIZES.1),
                align: self.align,
                boxed: self.boxed,
            },
            Geometry::Arrow { .. } => Geometry::Arrow {
                at: anchor(&self.a)?,
                dir: self.dir,
            },
        })
    }

    /// What the draft changes of `stored`, the shape being `geometry`; the fields it leaves as
    /// they are stay out, so that a locked drawing can still be unlocked.
    fn patch(&self, stored: &Drawing, geometry: Geometry) -> DrawingPatch {
        let style = self.style();
        DrawingPatch {
            name: (self.name.trim() != stored.name).then(|| self.name.trim().to_string()),
            description: (self.description != stored.description).then(|| self.description.clone()),
            show_description: (self.show_description != stored.show_description).then_some(self.show_description),
            shape: (geometry != stored.shape).then_some(geometry),
            style: (style != stored.style).then_some(style),
            show_price: (self.show_price != stored.show_price).then_some(self.show_price),
            locked: (self.locked != stored.locked).then_some(self.locked),
            hidden: (self.visible == stored.hidden).then_some(!self.visible),
        }
    }

    /// What the chart is shown in place of the stored drawing while the window edits it.
    fn preview(&self, stored: &Drawing) -> ChartObject {
        let shape = self.geometry(&stored.shape).unwrap_or_else(|| stored.shape.clone());
        ChartObject {
            id: stored.id,
            symbol: stored.symbol.clone(),
            geometry: shape,
            style: self.style(),
            label: Some(self.description.clone()).filter(|d| self.show_description && !d.is_empty()),
            show_price: self.show_price,
            selectable: !stored.locked,
        }
    }
}

/// Opens the window for drawing `id` (a text just drawn when `is_new`) and selects the drawing; a
/// window that was open goes, and a text it held that was never kept goes with it.
pub fn open(app: &mut ChanApp, id: u64, is_new: bool, now_us: u64) {
    if app.drawing_ui.dialog.as_ref().is_some_and(|d| d.id != id) {
        cancel(app, now_us);
    }
    let Some(drawing) = app.chan.drawings.get(id) else {
        return;
    };
    let draft = Draft::of(drawing);
    app.drawing_ui.dialog = Some(Dialog {
        id,
        is_new,
        base: drawing.updated_us,
        snapshot: draft.clone(),
        draft,
        focus_text: is_new,
        error: None,
    });
    app.chan.drawings.select(Some(id));
    crate::explain_stage::pause_by(app, crate::chan::explain::player::PauseBy::Dialog);
}

/// Whether the window is open.
pub fn is_open(app: &ChanApp) -> bool {
    app.drawing_ui.dialog.is_some()
}

/// Closes the window without applying the draft; a text that was just drawn and never kept is
/// removed.
pub fn cancel(app: &mut ChanApp, now_us: u64) {
    let Some(dialog) = app.drawing_ui.dialog.take() else {
        return;
    };
    app.trading.chart_objects.set_preview(None);
    if dialog.is_new {
        let _ = app
            .chan
            .drawings
            .apply(DrawingCommand::Discard { id: dialog.id }, Actor::Player, now_us);
    }
}

/// Draws the window while it is open and does what it was asked for.
pub fn window(app: &mut ChanApp, ctx: &Context, now_us: u64) {
    let Some(mut dialog) = app.drawing_ui.dialog.take() else {
        return;
    };
    let stored = app.chan.drawings.get(dialog.id).cloned();
    if let Some(d) = &stored {
        if d.updated_us != dialog.base && dialog.draft == dialog.snapshot {
            dialog.draft = Draft::of(d);
            dialog.snapshot = dialog.draft.clone();
            dialog.base = d.updated_us;
        }
    }
    let stale = stored.as_ref().is_some_and(|d| d.updated_us != dialog.base);
    let axis = stored
        .as_ref()
        .filter(|d| !matches!(d.shape, Geometry::HLine { .. }))
        .map(|_| app.trading.chart_axis());
    let others: Vec<String> = stored.as_ref().map_or_else(Vec::new, |d| {
        app.chan
            .drawings
            .drawings()
            .iter()
            .filter(|o| o.symbol == d.symbol && o.id != d.id)
            .map(|o| o.name.clone())
            .collect()
    });
    let title = match &stored {
        Some(d) => format!("{} · {}", ZH.dlg_title, d.name),
        None => ZH.dlg_title.to_string(),
    };
    let mut open = true;
    let mut ask = None;
    egui::Window::new(title)
        .id(Id::new(("kc_drawing_dialog", dialog.id)))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .default_width(340.0)
        .default_pos(egui::pos2(
            crate::layout::LEFT_WIDTH + crate::layout::DRAW_TOOLS_WIDTH + 24.0,
            110.0,
        ))
        .show(ctx, |ui| {
            ask = body(ui, &mut dialog, stored.as_ref(), stale, &others, axis.as_ref());
        });
    if !open {
        ask = Some(Ask::Cancel);
    }
    match ask {
        Some(Ask::Cancel) => {
            app.drawing_ui.dialog = Some(dialog);
            cancel(app, now_us);
            return;
        }
        Some(Ask::Reload) => {
            if let Some(d) = &stored {
                dialog.draft = Draft::of(d);
                dialog.snapshot = dialog.draft.clone();
                dialog.base = d.updated_us;
                dialog.error = None;
            }
        }
        Some(ask @ (Ask::Ok | Ask::Apply)) => {
            if let Some(d) = &stored {
                if let Some(shape) = dialog.draft.geometry(&d.shape) {
                    let cmd = DrawingCommand::Update {
                        id: d.id,
                        patch: dialog.draft.patch(d, shape),
                        base_updated_us: Some(dialog.base),
                    };
                    match app.chan.drawings.apply(cmd, Actor::Player, now_us) {
                        Ok(_) => {
                            dialog.is_new = false;
                            dialog.error = None;
                            if let Some(now) = app.chan.drawings.get(d.id) {
                                dialog.draft = Draft::of(now);
                                dialog.snapshot = dialog.draft.clone();
                                dialog.base = now.updated_us;
                            }
                            if ask == Ask::Ok {
                                app.trading.chart_objects.set_preview(None);
                                return;
                            }
                        }
                        Err(e) => dialog.error = Some(e.text()),
                    }
                }
            }
        }
        None => {}
    }
    let preview = stored
        .as_ref()
        .filter(|d| {
            dialog.draft != dialog.snapshot && dialog.draft.visible && !d.hidden && !app.chan.drawings.hide_all()
        })
        .map(|d| dialog.draft.preview(d));
    app.trading.chart_objects.set_preview(preview);
    app.drawing_ui.dialog = Some(dialog);
}

/// How many letters of `text` the embedded font cannot draw.
fn missing_glyphs(ctx: &Context, text: &str) -> usize {
    let font = FontId::proportional(13.0);
    ctx.fonts_mut(|f| {
        text.chars()
            .filter(|c| !c.is_whitespace() && !c.is_control() && !f.has_glyph(&font, *c))
            .count()
    })
}

/// The warning under a field when letters of it cannot be drawn.
fn glyph_warning(ui: &mut Ui, text: &str) {
    let n = missing_glyphs(ui.ctx(), text);
    if n > 0 {
        ui.label(
            egui::RichText::new(format!("{}{n}{}", ZH.dlg_glyphs_before, ZH.dlg_glyphs_after))
                .small()
                .color(theme::PENDING),
        );
    }
}

fn error_text(ui: &mut Ui, text: &str) {
    ui.label(egui::RichText::new(text).small().color(theme::WARN));
}

/// Where a time falls on the chart, told when it does not fall on a bar.
fn snap_hint(axis: Option<&DaysAxis>, time_us: i64) -> Option<&'static str> {
    match axis?.position_at(time_us) {
        Placement::At(_) => None,
        Placement::Before => Some(ZH.dlg_hint_before),
        Placement::Snapped { why, .. } => Some(match why {
            SnapReason::LunchBreak => ZH.dlg_hint_lunch,
            SnapReason::BeforeOpen => ZH.dlg_hint_before_open,
            SnapReason::AfterClose => ZH.dlg_hint_after_close,
            SnapReason::NotATradingDay => ZH.dlg_hint_no_day,
            SnapReason::Future => ZH.dlg_hint_future,
        }),
    }
}

/// The time field of a point: a text field with what is wrong or settled with it under it.
fn time_field(ui: &mut Ui, text: &mut String, axis: Option<&DaysAxis>, ok: &mut bool) {
    ui.vertical(|ui| {
        ui.add(
            egui::TextEdit::singleline(text)
                .desired_width(150.0)
                .hint_text(ZH.dlg_time_hint),
        );
        match parse_time(text) {
            None => {
                *ok = false;
                error_text(ui, ZH.dlg_err_time);
            }
            Some(us) => {
                if let Some(hint) = snap_hint(axis, us) {
                    ui.label(egui::RichText::new(hint).small().color(theme::HINT));
                }
            }
        }
    });
}

/// The price field of a point.
fn price_field(ui: &mut Ui, text: &mut String, ok: &mut bool) {
    ui.vertical(|ui| {
        ui.add(egui::TextEdit::singleline(text).desired_width(150.0));
        if parse_price(text).is_none() {
            *ok = false;
            error_text(ui, ZH.drawing_err_bad_price);
        }
    });
}

fn align_name(a: TextAlign) -> &'static str {
    match a {
        TextAlign::TopLeft => ZH.dlg_align_top_left,
        TextAlign::Top => ZH.dlg_align_top,
        TextAlign::TopRight => ZH.dlg_align_top_right,
        TextAlign::Left => ZH.dlg_align_left,
        TextAlign::Center => ZH.dlg_align_center,
        TextAlign::Right => ZH.dlg_align_right,
        TextAlign::BottomLeft => ZH.dlg_align_bottom_left,
        TextAlign::Bottom => ZH.dlg_align_bottom,
        TextAlign::BottomRight => ZH.dlg_align_bottom_right,
    }
}

/// The ways an arrow points, in the order they are offered.
pub(crate) const ARROW_DIRS: [ArrowDir; 4] = [ArrowDir::Up, ArrowDir::Down, ArrowDir::Left, ArrowDir::Right];

const ALIGNS: [TextAlign; 9] = [
    TextAlign::TopLeft,
    TextAlign::Top,
    TextAlign::TopRight,
    TextAlign::Left,
    TextAlign::Center,
    TextAlign::Right,
    TextAlign::BottomLeft,
    TextAlign::Bottom,
    TextAlign::BottomRight,
];

/// The least width of the column of the labels, so that the fields of every part of the page stand
/// under each other.
const LABELS_WIDTH: f32 = 64.0;

/// Draws a part of the page: a grid of two columns, the labels and their fields.
fn part(ui: &mut Ui, id: &str, rows: impl FnOnce(&mut Ui)) {
    egui::Grid::new(id)
        .num_columns(2)
        .min_col_width(LABELS_WIDTH)
        .spacing([12.0, 6.0])
        .show(ui, rows);
}

/// The part every drawing has: its name, its description, its look and its switches.
fn common_fields(ui: &mut Ui, draft: &mut Draft, stored: &Drawing, others: &[String], ok: &mut bool) {
    let is_arrow = matches!(stored.shape, Geometry::Arrow { .. });
    // Fields of a locked drawing cannot be edited; its lock and its visibility can be switched.
    ui.add_enabled_ui(!stored.locked, |ui| {
        part(ui, "kc_dlg_common", |ui| {
            ui.label(ZH.dlg_name);
            ui.vertical(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut draft.name)
                        .char_limit(NAME_MAX)
                        .desired_width(200.0),
                );
                let name = draft.name.trim();
                if name.is_empty() {
                    *ok = false;
                    error_text(ui, ZH.drawing_err_empty_name);
                } else if others.iter().any(|o| o == name) {
                    *ok = false;
                    error_text(ui, ZH.drawing_err_name_taken);
                }
                glyph_warning(ui, &draft.name);
            });
            ui.end_row();
            ui.label(ZH.dlg_description);
            ui.vertical(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut draft.description)
                        .char_limit(DESCRIPTION_MAX)
                        .desired_width(200.0),
                );
                ui.checkbox(&mut draft.show_description, ZH.dlg_show_description);
                glyph_warning(ui, &draft.description);
            });
            ui.end_row();
            ui.label(ZH.dlg_color);
            ui.horizontal(|ui| {
                let mut color =
                    Color32::from_rgba_unmultiplied(draft.color[0], draft.color[1], draft.color[2], draft.color[3]);
                if ui.color_edit_button_srgba(&mut color).changed() {
                    draft.color = color.to_srgba_unmultiplied();
                }
                for swatch in &SWATCHES[..SWATCH_ROW] {
                    let button = egui::Button::new("").fill(*swatch).min_size(egui::vec2(14.0, 14.0));
                    if ui.add(button).clicked() {
                        draft.color = [swatch.r(), swatch.g(), swatch.b(), draft.color[3]];
                    }
                }
            });
            ui.end_row();
            // An arrow is no line: it has a size in the place of a width.
            if !is_arrow {
                ui.label(ZH.dlg_line);
                egui::ComboBox::from_id_salt("kc_dlg_line")
                    .selected_text(line_name(draft.line))
                    .show_ui(ui, |ui| {
                        for line in [LineStyle::Solid, LineStyle::Dashed, LineStyle::Dotted] {
                            ui.selectable_value(&mut draft.line, line, line_name(line));
                        }
                    });
                ui.end_row();
            }
            ui.label(if is_arrow { ZH.dlg_arrow_size } else { ZH.dlg_width });
            ui.add(egui::DragValue::new(&mut draft.width).range(1..=MAX_WIDTH));
            ui.end_row();
            ui.label("");
            ui.checkbox(&mut draft.background, ZH.dlg_background);
            ui.end_row();
        });
    });
    part(ui, "kc_dlg_switches", |ui| {
        ui.label("");
        ui.checkbox(&mut draft.visible, ZH.dlg_visible);
        ui.end_row();
        ui.label("");
        ui.checkbox(&mut draft.locked, ZH.dlg_locked);
        ui.end_row();
    });
}

fn line_name(line: LineStyle) -> &'static str {
    match line {
        LineStyle::Solid => ZH.dlg_line_solid,
        LineStyle::Dashed => ZH.dlg_line_dashed,
        LineStyle::Dotted => ZH.dlg_line_dotted,
    }
}

/// The part of the drawing's kind: where its points lie and what else it has. `focus` puts the
/// keyboard into the words of a text.
fn shape_fields(
    ui: &mut Ui,
    draft: &mut Draft,
    shape: &Geometry,
    (axis, focus): (Option<&DaysAxis>, bool),
    ok: &mut bool,
) {
    let two_points = matches!(shape, Geometry::Trend { .. } | Geometry::Rect { .. });
    part(ui, "kc_dlg_params", |ui| {
        let (time, price) = if two_points {
            (ZH.dlg_start_time, ZH.dlg_start_price)
        } else {
            (ZH.dlg_time, ZH.dlg_price)
        };
        if !matches!(shape, Geometry::HLine { .. }) {
            ui.label(time);
            time_field(ui, &mut draft.a.time, axis, ok);
            ui.end_row();
        }
        if !matches!(shape, Geometry::VLine { .. }) {
            ui.label(price);
            price_field(ui, &mut draft.a.price, ok);
            ui.end_row();
        }
        if two_points {
            ui.label(ZH.dlg_end_time);
            time_field(ui, &mut draft.b.time, axis, ok);
            ui.end_row();
            ui.label(ZH.dlg_end_price);
            price_field(ui, &mut draft.b.price, ok);
            ui.end_row();
        }
        match shape {
            Geometry::HLine { .. } => {
                ui.label("");
                ui.checkbox(&mut draft.show_price, ZH.dlg_show_price);
                ui.end_row();
            }
            Geometry::VLine { .. } => {}
            Geometry::Trend { .. } => {
                ui.label("");
                ui.checkbox(&mut draft.ray_left, ZH.dlg_ray_left);
                ui.end_row();
                ui.label("");
                ui.checkbox(&mut draft.ray_right, ZH.dlg_ray_right);
                ui.end_row();
            }
            Geometry::Rect { .. } => {
                ui.label("");
                ui.checkbox(&mut draft.fill, ZH.dlg_fill);
                ui.end_row();
                ui.label(ZH.dlg_fill_opacity);
                ui.add_enabled(draft.fill, egui::Slider::new(&mut draft.opacity, 0..=100).suffix("%"));
                ui.end_row();
            }
            Geometry::Text { .. } => {
                ui.label(ZH.dlg_text);
                ui.vertical(|ui| {
                    let field = ui.add(
                        egui::TextEdit::multiline(&mut draft.text)
                            .char_limit(TEXT_MAX)
                            .desired_rows(3)
                            .desired_width(200.0),
                    );
                    if focus {
                        field.request_focus();
                    }
                    glyph_warning(ui, &draft.text);
                });
                ui.end_row();
                ui.label(ZH.dlg_size);
                ui.add(egui::DragValue::new(&mut draft.size).range(TEXT_SIZES.0..=TEXT_SIZES.1));
                ui.end_row();
                ui.label(ZH.dlg_align);
                egui::ComboBox::from_id_salt("kc_dlg_align")
                    .selected_text(align_name(draft.align))
                    .show_ui(ui, |ui| {
                        for align in ALIGNS {
                            ui.selectable_value(&mut draft.align, align, align_name(align));
                        }
                    });
                ui.end_row();
                ui.label("");
                ui.checkbox(&mut draft.boxed, ZH.dlg_boxed);
                ui.end_row();
            }
            Geometry::Arrow { .. } => {
                ui.label(ZH.dlg_direction);
                ui.horizontal(|ui| {
                    for dir in ARROW_DIRS {
                        ui.selectable_value(&mut draft.dir, dir, dir_name(dir));
                    }
                });
                ui.end_row();
            }
        }
    });
}

/// The window's content; what the player asked for comes back.
fn body(
    ui: &mut Ui,
    dialog: &mut Dialog,
    stored: Option<&Drawing>,
    stale: bool,
    others: &[String],
    axis: Option<&DaysAxis>,
) -> Option<Ask> {
    let Some(stored) = stored else {
        ui.label(egui::RichText::new(ZH.dlg_deleted).color(theme::WARN));
        return ui.button(ZH.help_close).clicked().then_some(Ask::Cancel);
    };
    let mut ask = None;
    let mut ok = true;
    if stale {
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(ZH.drawing_err_stale).color(theme::PENDING));
            if ui.button(ZH.dlg_reload).clicked() {
                ask = Some(Ask::Reload);
            }
        });
    }
    let focus = std::mem::take(&mut dialog.focus_text);
    common_fields(ui, &mut dialog.draft, stored, others, &mut ok);
    ui.add_enabled_ui(!stored.locked, |ui| {
        shape_fields(ui, &mut dialog.draft, &stored.shape, (axis, focus), &mut ok);
    });
    if let Some(error) = dialog.error {
        error_text(ui, error);
    }
    ui.separator();
    ui.horizontal(|ui| {
        let usable = ok && !stale;
        if ui.add_enabled(usable, egui::Button::new(ZH.dlg_ok)).clicked() {
            ask = Some(Ask::Ok);
        }
        if ui.add_enabled(usable, egui::Button::new(ZH.dlg_apply)).clicked() {
            ask = Some(Ask::Apply);
        }
        if ui.button(ZH.dlg_cancel).clicked() {
            ask = Some(Ask::Cancel);
        }
    });
    ask
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chan::drawings::{Applied, DrawingError, DrawingStore};

    fn price(cents: i64) -> Price {
        Price::new(cents, 2).expect("a price")
    }

    /// A drawing of each kind in an open store, with the store.
    fn store_with(shape: Geometry) -> (DrawingStore, Drawing) {
        let mut store = DrawingStore::default();
        store.reset(true);
        let cmd = DrawingCommand::Create {
            symbol: "600519".into(),
            shape,
            style: None,
            show_price: None,
            name: None,
            description: None,
        };
        let Ok(Applied::Created { id, .. }) = store.apply(cmd, Actor::Player, 1) else {
            panic!("created")
        };
        let drawing = store.get(id).unwrap().clone();
        (store, drawing)
    }

    #[test]
    fn a_time_is_shanghai_time_and_settles_on_the_end_of_the_bar_it_falls_in() {
        // 10:35 in Shanghai is 02:35 UTC on the same day.
        let end = parse_time("2026-12-09 10:35").unwrap();
        assert_eq!(end, 1_796_783_700_000_000);
        assert_eq!(format_time(end), "2026-12-09 10:35");
        assert_eq!(parse_time("  2026-12-09 10:35:00 "), Some(end));
        // A moment inside a bar belongs to the bar that ends after it; one on the end to that bar.
        assert_eq!(parse_time("2026-12-09 10:31"), Some(end));
        assert_eq!(parse_time("2026-12-09 10:30:01"), Some(end));
        assert_eq!(parse_time("2026-12-09 10:30"), Some(end - 300_000_000));
        for bad in ["", "10:35", "2026-13-09 10:35", "2026-12-09", "abc"] {
            assert_eq!(parse_time(bad), None, "{bad:?}");
        }
        assert_eq!(format_time(0), "1970-01-01 08:00");
    }

    #[test]
    fn a_price_is_a_positive_number_on_the_grid_of_the_market() {
        assert_eq!(parse_price("1455"), Some(price(145_500)));
        assert_eq!(parse_price(" 14.555 "), Some(price(1_456)));
        assert_eq!(
            parse_price("0.004"),
            Some(price(1)),
            "no price is below the smallest step"
        );
        for bad in ["", "abc", "0", "-3", "NaN", "inf"] {
            assert_eq!(parse_price(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn the_opacity_the_slider_shows_and_the_alpha_the_chart_gets_agree() {
        for p in 0..=100u8 {
            assert_eq!(percent(alpha(p)), p, "{p}");
        }
        assert_eq!((alpha(0), alpha(100), alpha(200)), (0, 255, 255));
    }

    #[test]
    fn the_draft_of_every_kind_reads_back_as_the_shape_it_came_from() {
        let point = |t: i64, c: i64| Anchor {
            time_us: t,
            price: price(c),
        };
        let t = parse_time("2026-12-09 10:35").unwrap();
        let shapes = [
            Geometry::HLine { price: price(150_500) },
            Geometry::VLine { time_us: t },
            Geometry::Trend {
                a: point(t, 100),
                b: point(t + 300_000_000, 200),
                ray_left: false,
                ray_right: true,
            },
            Geometry::Rect {
                a: point(t, 100),
                b: point(t + 600_000_000, 200),
            },
            Geometry::Text {
                at: point(t, 300),
                text: "一\n二".into(),
                size: 18,
                align: TextAlign::Center,
                boxed: true,
            },
            Geometry::Arrow {
                at: point(t, 300),
                dir: ArrowDir::Left,
            },
        ];
        for shape in shapes {
            let (_, d) = store_with(shape.clone());
            let draft = Draft::of(&d);
            assert_eq!(draft.geometry(&d.shape), Some(shape.clone()), "{shape:?}");
            assert_eq!(draft.style(), d.style);
            // Nothing is edited, so the patch is empty.
            assert_eq!(draft.patch(&d, shape), DrawingPatch::default());
        }
    }

    #[test]
    fn the_start_is_the_earlier_point_and_a_shape_drawn_to_the_left_is_not_changed_by_that() {
        let point = |t: i64, c: i64| Anchor {
            time_us: t,
            price: price(c),
        };
        let (early, late) = (
            parse_time("2026-12-09 10:35").unwrap(),
            parse_time("2026-12-09 11:05").unwrap(),
        );
        // Drawn from the right to the left.
        let shape = Geometry::Rect {
            a: point(late, 200),
            b: point(early, 100),
        };
        let (_, d) = store_with(shape.clone());
        let mut draft = Draft::of(&d);
        assert_eq!(
            (draft.a.time.as_str(), draft.a.price.as_str()),
            ("2026-12-09 10:35", "1.00")
        );
        assert_eq!(
            (draft.b.time.as_str(), draft.b.price.as_str()),
            ("2026-12-09 11:05", "2.00")
        );
        assert_eq!(
            draft.patch(&d, draft.geometry(&d.shape).unwrap()),
            DrawingPatch::default()
        );
        // What is typed at the start changes the earlier point.
        draft.a.price = "1.5".into();
        let changed = Geometry::Rect {
            a: point(late, 200),
            b: point(early, 150),
        };
        assert_eq!(draft.geometry(&d.shape), Some(changed));
    }

    #[test]
    fn the_patch_names_what_the_draft_changes_and_a_field_that_cannot_be_read_stops_the_shape() {
        let (_, d) = store_with(Geometry::HLine { price: price(150_500) });
        let mut draft = Draft::of(&d);
        draft.name = "  压力  ".into();
        draft.width = 3;
        draft.visible = false;
        draft.a.price = "1600".into();
        let shape = draft.geometry(&d.shape).unwrap();
        let patch = draft.patch(&d, shape.clone());
        assert_eq!(patch.name.as_deref(), Some("压力"));
        assert_eq!(patch.shape, Some(shape));
        assert_eq!(patch.hidden, Some(true));
        assert_eq!(patch.style.map(|s| s.width), Some(3));
        assert_eq!((patch.locked, patch.description, patch.show_price), (None, None, None));
        draft.a.price = "1.6x".into();
        assert_eq!(draft.geometry(&d.shape), None);
        // The preview falls back to the stored shape while a field cannot be read.
        assert_eq!(draft.preview(&d).geometry, d.shape);
    }

    #[test]
    fn a_locked_drawing_can_only_be_unlocked_by_a_draft_that_changes_nothing_else() {
        let (mut store, d) = store_with(Geometry::HLine { price: price(150_500) });
        let lock = DrawingPatch {
            locked: Some(true),
            ..DrawingPatch::default()
        };
        let update = |patch| DrawingCommand::Update {
            id: d.id,
            patch,
            base_updated_us: None,
        };
        store.apply(update(lock), Actor::Player, 2).unwrap();
        let locked = store.get(d.id).unwrap().clone();
        let mut draft = Draft::of(&locked);
        assert!(draft.locked);
        draft.locked = false;
        let patch = draft.patch(&locked, draft.geometry(&locked.shape).unwrap());
        assert_eq!(
            patch,
            DrawingPatch {
                locked: Some(false),
                ..DrawingPatch::default()
            }
        );
        draft.name = "x".into();
        let patch = draft.patch(&locked, draft.geometry(&locked.shape).unwrap());
        assert_eq!(store.apply(update(patch), Actor::Player, 3), Err(DrawingError::Locked));
        draft.name = locked.name.clone();
        let patch = draft.patch(&locked, draft.geometry(&locked.shape).unwrap());
        assert!(store.apply(update(patch), Actor::Player, 3).is_ok());
        assert!(!store.get(d.id).unwrap().locked);
    }

    #[test]
    fn every_alignment_has_a_name_of_its_own() {
        let names: std::collections::BTreeSet<&str> = ALIGNS.iter().map(|a| align_name(*a)).collect();
        assert_eq!(names.len(), 9);
        assert_eq!(ALIGNS[0], TextAlign::TopLeft);
        assert!(ALIGNS.contains(&TextAlign::default()));
    }
}
