//! The left column: the character's portrait and name plate, and the list of the drawings.
//!
//! The figure stands at the top, as high as the column's width makes it. Under it come the name
//! plate and the rows, and the list takes all that is left, so that a higher window gives a longer
//! list and no empty room around the figure.
//!
//! Left of her name stands the button that pauses and resumes her: two bars while she is at work, a
//! triangle while she is paused.
//!
//! The portrait is read from the character folder at run time (`portrait.png`), once. Without the
//! file, or when it cannot be decoded, a portrait is drawn with the painter instead, so that the
//! window works from a fresh checkout.
//!
//! With the figure hidden (`hide_character` in `chan.toml`) the drawn badge stands in for both the
//! animation and the portrait, so nothing on screen moves or shows a face.
//!
//! While she thinks, a few words of what about stand in a block of their own between the rows and
//! the list. The block keeps its place while she has nothing to say, so nothing moves.

use std::path::{Path, PathBuf};

use egui::containers::panel::PanelState;
use egui::{
    Align, Align2, Color32, Context, FontId, Id, Layout, Pos2, Rect, RichText, Sense, Shape, Stroke, TextStyle,
    TextureHandle, TextureOptions, Ui, Vec2,
};
use kunlun_trading_app::model::timefmt::now_us;
use kunlun_trading_app::theme;

use crate::app::ChanApp;
use crate::chan::schedule::{Gates, DAY_CAP};
use crate::character::draw::{self, CANVAS_1X};
use crate::character::loader::Scale;
use crate::character::manifest::ClipId;
use crate::character::params::ParamEvent;
use crate::character::speech::{self, SpeechPlan};
use crate::explain_stage::Head;
use crate::i18n::ZH;
use crate::ui::colors::CHAN;
use crate::ui::drawing_list;
use crate::ui::round_row::{self, RoundRow};

/// File name of the portrait inside the character folder.
const PORTRAIT_FILE: &str = "portrait.png";
/// Folder of the character, below `characters/`.
const CHARACTER_DIR: &str = "kunlun-chan";
/// Fill of the drawn portrait.
const JADE_WHITE: Color32 = Color32::from_rgb(0xCF, 0xE6, 0xDA);
/// Outline of the drawn portrait and colour of its character.
const INK_BLUE: Color32 = Color32::from_rgb(0x1E, 0x2A, 0x44);

/// The folders the character may be read from, the first that holds the portrait wins: next to the
/// executable and, in a debug build, in the source tree.
pub fn character_dirs(exe_dir: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(dir) = exe_dir {
        dirs.push(dir.join("characters").join(CHARACTER_DIR));
    }
    if cfg!(debug_assertions) {
        dirs.push(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("characters")
                .join(CHARACTER_DIR),
        );
    }
    dirs
}

/// The portrait: loaded on first use, then kept.
#[derive(Default)]
pub struct Portrait {
    /// Folders to look in, in order
    dirs: Vec<PathBuf>,
    /// The texture, once the file was read and decoded
    texture: Option<TextureHandle>,
    /// A load was tried, whether or not it found a picture
    tried: bool,
}

impl Portrait {
    /// A portrait read from the first of `dirs` that holds the file.
    pub fn new(dirs: Vec<PathBuf>) -> Self {
        Portrait {
            dirs,
            texture: None,
            tried: false,
        }
    }

    /// The texture, made at the first call; `None` when there is no usable file.
    fn texture(&mut self, ctx: &Context) -> Option<&TextureHandle> {
        if !self.tried {
            self.tried = true;
            self.texture = self.dirs.iter().find_map(|dir| load(ctx, &dir.join(PORTRAIT_FILE)));
        }
        self.texture.as_ref()
    }
}

/// Reads and decodes `path` into a texture; the reason of a failure is logged.
fn load(ctx: &Context, path: &Path) -> Option<TextureHandle> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) => {
            if path.exists() {
                tracing::warn!("chan.portrait: read.failed path=\"{}\" err=\"{e}\"", path.display());
            }
            return None;
        }
    };
    let image = match image::load_from_memory(&bytes) {
        Ok(i) => i.to_rgba8(),
        Err(e) => {
            tracing::warn!("chan.portrait: decode.failed path=\"{}\" err=\"{e}\"", path.display());
            return None;
        }
    };
    let size = [
        usize::try_from(image.width()).ok()?,
        usize::try_from(image.height()).ok()?,
    ];
    let color = egui::ColorImage::from_rgba_unmultiplied(size, image.as_raw());
    Some(ctx.load_texture("kunlun_chan_portrait", color, TextureOptions::LINEAR))
}

/// Side of the pause button.
const PAUSE_BUTTON: f32 = 22.0;

/// Height of the block of her words.
const SPEECH_HEIGHT: f32 = 40.0;
/// Size of the font of her words.
const SPEECH_FONT: f32 = 17.0;

/// Name of the panel of the name plate and the rows under the figure.
const STATS_PANEL: &str = "kc_left_stats";

/// The height of the figure in a column `width` wide: that of the clips' canvas drawn over the
/// whole width.
fn figure_height(width: f32) -> f32 {
    width.max(0.0) * CANVAS_1X.y / CANVAS_1X.x
}

/// The height of the list of the drawings: what the figure and the `stats` points under it leave
/// of a column of the size `column`, in whole points. In a column too low for all three the list
/// keeps its least height and the figure gets smaller.
fn list_height(column: Vec2, stats: f32) -> f32 {
    (column.y - figure_height(column.x) - stats)
        .floor()
        .max(drawing_list::MIN_HEIGHT)
}

/// Draws the column: the animation (the portrait while there is none, the drawn badge while the
/// figure is hidden) above the name plate, the parameters and the player's day, and the list of
/// the drawings at the foot.
pub fn show(app: &mut ChanApp, ui: &mut Ui) {
    let mut actions = Vec::new();
    let column = ui.available_size();
    // As high as it was drawn in the last frame; the first frame does not know it yet.
    let stats_height = PanelState::load(ui.ctx(), Id::new(STATS_PANEL)).map_or(0.0, |s| s.size().y);
    // Declared first, so that it lies at the very foot of the column, below the name plate.
    // A folded list is a panel of its own, so that the height the player gave the open one is kept.
    if app.drawing_ui.list_folded() {
        egui::TopBottomPanel::bottom("kc_left_objects_folded")
            .resizable(false)
            .show_inside(ui, |ui| drawing_list::show(app, ui, now_us()));
    } else {
        // The player can drag it higher, which makes the figure smaller. egui remembers the height of
        // a panel by its id, so the id holds the height it opens with: a window of another size opens
        // it at the height that fits there.
        let height = list_height(column, stats_height);
        egui::TopBottomPanel::bottom(Id::new("kc_left_objects").with(height as i32))
            .resizable(true)
            .default_height(height)
            .min_height(height)
            .max_height((column.y * 0.5).max(height))
            .show_inside(ui, |ui| drawing_list::show(app, ui, now_us()));
    }
    let room = (ui.available_height() - stats_height).max(0.0);
    let rect = egui::TopBottomPanel::top("kc_left_figure")
        .frame(egui::Frame::NONE)
        .show_separator_line(false)
        .exact_height(figure_height(column.x).min(room))
        .show_inside(ui, |ui| {
            ui.set_min_height(ui.available_height());
            ui.max_rect()
        })
        .inner;
    egui::TopBottomPanel::top(STATS_PANEL)
        .show_separator_line(false)
        .show_inside(ui, |ui| stats(app, ui, &mut actions));
    if app.character.is_hidden() {
        draw_placeholder(ui, rect);
        // The bubble's tail starts at the rim of the badge that faces the bubble.
        let radius = (rect.width().min(rect.height()) * 0.4).max(0.0);
        let head = Head {
            center: rect.center(),
            radii: Vec2::splat(radius.max(1.0)),
        };
        app.explain.set_figure(head, rect.center());
        for action in actions {
            apply_debug(app, action, now_us());
        }
        return;
    }
    // The bubble's tail starts at the edge of her head, and the bubble stands over her chest when the
    // chart has no room for it. Her head is the upper fifth of the picture, in the middle.
    let figure = draw::fit_rect(rect, CANVAS_1X);
    let head = Head {
        center: figure.min + Vec2::new(figure.width() * 0.5, figure.height() * 0.21),
        radii: Vec2::new(figure.width() * 0.19, figure.height() * 0.155),
    };
    app.explain.set_figure(
        head,
        figure.min + Vec2::new(figure.width() * 0.5, figure.height() * 0.42),
    );
    let ctx = ui.ctx().clone();
    let factor = if app.character.scale() == Scale::X2 { 2.0 } else { 1.0 };
    match draw::picture_size(app.character.plan(), app.character.cache(), factor) {
        Some(size) => {
            let character = &app.character;
            draw::paint_face(
                &ui.painter_at(rect),
                draw::fit_rect(rect, size),
                character.face(),
                character.plan(),
                character.cache(),
                &|pic| character.still(pic).map(TextureHandle::id),
            );
        }
        None => draw_portrait(app, ui, &ctx, rect),
    }
    for action in actions {
        apply_debug(app, action, now_us());
    }
}

/// The portrait, or the drawn one, in `rect`.
fn draw_portrait(app: &mut ChanApp, ui: &mut Ui, ctx: &Context, rect: Rect) {
    let texture = app.portrait.texture(ctx).map(|t| (t.id(), t.size_vec2()));
    match texture {
        Some((id, size)) => {
            let scale = (rect.width() / size.x).min(rect.height() / size.y).clamp(0.0, 1.0);
            let image_rect = Rect::from_center_size(rect.center(), size * scale);
            ui.painter().image(
                id,
                image_rect,
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                Color32::WHITE,
            );
        }
        None => draw_placeholder(ui, rect),
    }
}

/// What a button of the development menu does.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DebugAction {
    /// Play a clip: a loop clip stays, a clip that plays once plays once
    Clip(ClipId),
    /// Back to the clip the state asks for
    Auto,
    /// Hold words under her name, or let them follow what she does with `None`
    Words(Option<&'static str>),
    /// An event on the parameters
    Param(ParamEvent),
    /// A new trading day starts
    NewDay,
    /// One 5-minute bar passes
    Bar,
}

/// Does what a button of the development menu asks, as of `now_us`.
pub fn apply_debug(app: &mut ChanApp, action: DebugAction, now_us: u64) {
    tracing::info!("chan.debug: {action:?}");
    match action {
        DebugAction::Clip(clip) => app.character.debug_play(clip),
        DebugAction::Auto => app.character.forced = None,
        DebugAction::Words(w) => app.character.held_words = w,
        DebugAction::Param(ParamEvent::GapOrBreakout { .. }) => {
            let e = ParamEvent::GapOrBreakout { at_us: now_us };
            app.character.apply_event(&mut app.chan.params, e);
        }
        DebugAction::Param(e) => app.character.apply_event(&mut app.chan.params, e),
        DebugAction::NewDay => {
            let params = &mut app.chan.params;
            if params.day == 0 {
                params.day = app.chan.view.as_ref().map_or(20_000_101, |v| v.day);
            }
            let next = params.day + 1;
            params.on_day(next, &app.character.manifest.deltas);
        }
        DebugAction::Bar => app.chan.params.on_bar(now_us, &app.character.manifest.deltas),
    }
}

/// The button that pauses her, or resumes her while she is paused. Its signs are painted, as the
/// embedded font has neither, and it senses clicks without taking the keyboard's focus, so that the
/// space bar still does the same after a click.
fn pause_button(app: &mut ChanApp, ui: &mut Ui) {
    let paused = app.chan.pause.paused;
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(PAUSE_BUTTON), Sense::CLICK);
    let look = ui.style().interact(&response);
    let painter = ui.painter();
    painter.rect_filled(rect, look.corner_radius, look.weak_bg_fill);
    let (c, ink) = (rect.center(), look.fg_stroke.color);
    if paused {
        let triangle = vec![
            c + Vec2::new(-4.0, -6.0),
            c + Vec2::new(6.0, 0.0),
            c + Vec2::new(-4.0, 6.0),
        ];
        painter.add(Shape::convex_polygon(triangle, theme::OK, Stroke::NONE));
    } else {
        for x in [-3.5, 3.5] {
            let bar = Rect::from_center_size(c + Vec2::new(x, 0.0), Vec2::new(3.5, 12.0));
            painter.rect_filled(bar, 0.0, ink);
        }
    }
    let what = crate::i18n::named(if paused { ZH.pause_resume } else { ZH.pause });
    if response.on_hover_text(format!("{what}\n{}", ZH.pause_hint)).clicked() {
        app.chan.toggle_pause(now_us());
    }
}

/// The block of her words: what she thinks about while she thinks, else empty.
fn speech_block(ui: &mut Ui, plan: &SpeechPlan) {
    let size = Vec2::new(ui.available_width(), SPEECH_HEIGHT);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 4.0, ui.visuals().faint_bg_color);
    let at = rect.left_center() + Vec2::new(10.0, 0.0);
    for (words, alpha) in &plan.words {
        painter.text(
            at,
            Align2::LEFT_CENTER,
            words,
            FontId::proportional(SPEECH_FONT),
            CHAN.gamma_multiply(alpha * plan.alpha),
        );
    }
}

/// The name plate with the pause button, the round row, the block of her words and, when switched
/// on, the development menu.
fn stats(app: &mut ChanApp, ui: &mut Ui, actions: &mut Vec<DebugAction>) {
    let params = app.chan.params.clone();
    ui.add_space(4.0);
    // As high as the name, so that the button before it stands at the same middle.
    let height = ui.text_style_height(&TextStyle::Heading).max(PAUSE_BUTTON);
    let row = Vec2::new(ui.available_width(), height);
    ui.allocate_ui_with_layout(row, Layout::left_to_right(Align::Center), |ui| {
        pause_button(app, ui);
        ui.heading(crate::i18n::name());
        if params.win_streak >= 2 {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(
                    RichText::new(format!("{}{}", params.win_streak, ZH.streak_suffix))
                        .color(theme::PENDING)
                        .strong(),
                );
            });
        }
    });
    ui.separator();
    let cap = app.chan.config.turn_cap.unwrap_or(DAY_CAP);
    let view = app.chan.view.as_ref();
    let gates = Gates::of(
        cap,
        view.is_some_and(|v| v.trading_day),
        app.chan.pause.paused,
        app.brain.can_decide() || app.chan.turns.is_active(),
    );
    let sched = (view.is_some() && app.chan.orders_ready()).then_some(&app.chan.turns.scheduler);
    let row = RoundRow::of(sched, &gates, app.chan.turns.is_active(), now_us());
    round_row::show(ui, &row, app.chan.turns.turns_today(), cap);
    speech_block(ui, app.character.speech());
    if app.chan.config.debug {
        debug_menu(app, ui, actions);
    }
}

/// The development menu: every clip (not while the figure is hidden), everything she may say while
/// she thinks, every event, a new day, a bar.
fn debug_menu(app: &mut ChanApp, ui: &mut Ui, actions: &mut Vec<DebugAction>) {
    let hidden = app.character.is_hidden();
    ui.collapsing(ZH.debug_title, |ui| {
        if !hidden {
            ui.horizontal_wrapped(|ui| {
                for clip in ClipId::ALL {
                    if ui.small_button(clip.name()).clicked() {
                        actions.push(DebugAction::Clip(clip));
                    }
                }
                if ui.small_button(ZH.debug_auto).clicked() {
                    actions.push(DebugAction::Auto);
                }
            });
        }
        ui.label(ZH.debug_words);
        ui.horizontal_wrapped(|ui| {
            for words in speech::all_words() {
                let held = app.character.held_words == Some(words);
                if ui.selectable_label(held, words).clicked() {
                    actions.push(DebugAction::Words((!held).then_some(words)));
                }
            }
        });
        ui.horizontal_wrapped(|ui| {
            for (name, e) in DEBUG_EVENTS {
                if ui.small_button(name).clicked() {
                    actions.push(DebugAction::Param(e));
                }
            }
            if ui.small_button(ZH.debug_new_day).clicked() {
                actions.push(DebugAction::NewDay);
            }
            if ui.small_button(ZH.debug_bar).clicked() {
                actions.push(DebugAction::Bar);
            }
        });
        ui.horizontal(|ui| {
            ui.checkbox(&mut app.character.chatting, ZH.debug_chatting);
            ui.checkbox(&mut app.character.deciding, ZH.debug_deciding);
        });
    });
}

/// The event buttons of the development menu.
const DEBUG_EVENTS: [(&str, ParamEvent); 11] = [
    ("profit 1R", ParamEvent::ProfitExit { r: 1.0 }),
    ("profit 3R", ParamEvent::ProfitExit { r: 3.0 }),
    ("loss", ParamEvent::StopOut),
    ("followed", ParamEvent::PlayerFollowedAndWon),
    ("ignored", ParamEvent::PlayerIgnoredWarningAndLost),
    ("advice", ParamEvent::PlayerTookAdvice),
    ("chased", ParamEvent::PlayerChasedAndLost),
    ("cancelled", ParamEvent::OrderCancelledByOther),
    ("sold", ParamEvent::PositionSoldByOther),
    ("watch paid", ParamEvent::WatchPaidOff),
    ("rejected", ParamEvent::OrderRejected),
];

/// The drawn portrait: a jade-white disc with an ink-blue outline and the character's first glyph.
fn draw_placeholder(ui: &Ui, rect: Rect) {
    let radius = (rect.width().min(rect.height()) * 0.4).max(0.0);
    let painter = ui.painter();
    painter.circle(rect.center(), radius, JADE_WHITE, Stroke::new(4.0_f32, INK_BLUE));
    let glyph = crate::i18n::name().chars().next().map(String::from).unwrap_or_default();
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        glyph,
        FontId::proportional(radius * 1.1),
        INK_BLUE,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_takes_what_the_figure_at_the_columns_width_and_the_rows_leave() {
        assert_eq!(figure_height(CANVAS_1X.x), CANVAS_1X.y);
        let width = 324.0;
        let figure = figure_height(width);
        assert!((figure - 471.27).abs() < 0.01);
        // Every point a higher window adds goes to the list.
        let start = list_height(Vec2::new(width, 866.0), 100.0);
        assert_eq!(start, 294.0);
        assert_eq!(list_height(Vec2::new(width, 966.0), 100.0), start + 100.0);
        // The figure keeps its height, and less than a point is left over.
        let left = 866.0 - start - 100.0 - figure;
        assert!((0.0..1.0).contains(&left), "{left}");
        // A low window leaves the list its least height.
        assert_eq!(list_height(Vec2::new(width, 600.0), 100.0), drawing_list::MIN_HEIGHT);
    }

    /// One frame of the portrait alone in a headless context.
    fn frame(ctx: &Context, portrait: &mut Portrait) {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 700.0))),
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let texture = portrait.texture(ctx).map(|t| t.id());
                if texture.is_none() {
                    draw_placeholder(ui, ui.max_rect());
                }
            });
        });
    }

    fn allocated(ctx: &Context) -> usize {
        ctx.tex_manager().read().num_allocated()
    }

    #[test]
    fn the_portrait_falls_back_to_the_drawn_placeholder_and_loads_a_file_once() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let mut portrait = Portrait::new(vec![dir.path().to_path_buf()]);
        frame(&ctx, &mut portrait);
        let base = allocated(&ctx);
        assert!(portrait.texture.is_none(), "no file, no texture");
        assert!(portrait.tried);

        // A file that appears later is not looked for again by the same portrait.
        let mut other = Portrait::new(vec![dir.path().to_path_buf()]);
        image::RgbaImage::from_pixel(8, 8, image::Rgba([10, 20, 30, 255]))
            .save(dir.path().join(PORTRAIT_FILE))
            .unwrap();
        frame(&ctx, &mut portrait);
        assert!(portrait.texture.is_none());

        frame(&ctx, &mut other);
        assert!(other.texture.is_some());
        assert_eq!(allocated(&ctx), base + 1);
        frame(&ctx, &mut other);
        assert_eq!(allocated(&ctx), base + 1, "made once, then reused");
    }

    #[test]
    fn a_file_that_is_not_a_picture_draws_the_placeholder() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(PORTRAIT_FILE), b"not a png").unwrap();
        let ctx = Context::default();
        let mut portrait = Portrait::new(vec![dir.path().to_path_buf()]);
        frame(&ctx, &mut portrait);
        assert!(portrait.texture.is_none());
    }
}
