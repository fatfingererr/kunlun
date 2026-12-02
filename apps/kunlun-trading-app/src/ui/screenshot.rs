//! The status bar's screenshot menu and the screenshots it takes
//! ([`crate::model::screenshot`]).
//!
//! `截图`, left of the settings button, opens a menu of two rows, `整个程序` and `价格走势`, each
//! with `复制` and `保存`, and under them `打开保存目录`, which opens `screenshots/` in the file
//! manager (created first when missing). Its buttons are drawn as buttons, framed and filled as
//! everywhere else in the App (the menu's own style hides that until hovered), and as small: each
//! just around its text, none stretched to the menu's width. The chart's row
//! is greyed out while no chart is drawn (logged out), the folder's button without the
//! executable's directory, and the menu's button while a screenshot is taken or saved. A pick
//! waits [`WAIT_FRAMES`] frames, so that the
//! closed menu is not in the picture, then asks the window for its pixels
//! ([`egui::ViewportCommand::Screenshot`]): what the App drew inside the window's frame (the title
//! bar is not part of it), a window of the App open over it included, also while another program
//! covers the window. The chart's screenshot is the part the chart drew in that frame: its title,
//! last price, header controls, plot and axes. A window that sends no pixels within
//! [`REPLY_TIMEOUT_S`] seconds fails the screenshot.
//!
//! Copying puts the image on the clipboard; saving writes the PNG on its own thread into
//! `screenshots/` next to the executable. For a few seconds a note left of the button says what
//! became of it: `已复制到剪贴板`, `已保存 600519_20261117_143025.png` (hovering it shows the whole
//! path) or why it failed (`截图失败：…`, in the warning colour and for longer), as does a folder
//! that could not be opened (`无法打开保存目录：…`). Whether the clipboard took the image is not
//! known: egui only logs a failure.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;

use egui::{Button, Color32, ColorImage, Context, Event, Grid, Label, Rect, RichText, Ui, UserData, ViewportCommand};

use crate::app::TradingApp;
use crate::i18n::Texts;
use crate::model::screenshot::{
    crop_opaque, pixel_rect, save_png, PixelRect, ShotAction, ShotRequest, ShotTarget, DIR,
};
use crate::model::timefmt::now_us;
use crate::theme;

/// Frames drawn after a pick before the window is asked for its pixels: the menu closes in the
/// first, so neither it nor its fading is in the picture.
pub(crate) const WAIT_FRAMES: u8 = 2;

/// Seconds the window has to send its pixels.
pub(crate) const REPLY_TIMEOUT_S: f64 = 3.0;

/// Seconds the note on a screenshot copied or saved stays.
const NOTE_S: f64 = 4.0;

/// Seconds the note on a failed screenshot stays.
const FAILED_NOTE_S: f64 = 10.0;

/// What was picked in the menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MenuPick {
    /// A screenshot
    Shot(ShotTarget, ShotAction),
    /// Opening the folder screenshots are saved in
    OpenDir,
}

/// Directory the screenshots of the App started from `exe_dir` are saved in.
pub fn dir_in(exe_dir: &Path) -> PathBuf {
    exe_dir.join(DIR)
}

/// Where a screenshot stands.
enum Step {
    /// None under way
    Idle,
    /// Picked; the window is asked for its pixels once `frames` more frames were drawn
    Waiting { req: ShotRequest, frames: u8 },
    /// The window was asked for its pixels at `at` (egui's clock, seconds), when the chart was drawn
    /// in `chart` (points) at `ppp` pixels per point
    Asked {
        req: ShotRequest,
        chart: Option<Rect>,
        ppp: f32,
        at: f64,
    },
    /// Being saved on its own thread
    Saving {
        req: ShotRequest,
        done: Receiver<io::Result<PathBuf>>,
    },
}

/// Why a screenshot failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Failure {
    /// The directory of the executable is not known, so there is nowhere to save
    NoDir,
    /// The chart was not drawn
    NoChart,
    /// The window sent no pixels in time
    NoReply,
    /// The window sent an empty image
    Empty,
    /// Saving failed: the system's message
    Io(String),
}

/// What became of the last screenshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Outcome {
    Copied,
    Saved(PathBuf),
    Failed(Failure),
    /// The save folder could not be opened: the system's message
    OpenFailed(String),
}

/// The screenshots: the one under way and what became of the last.
pub(crate) struct Screenshots {
    /// Directory screenshots are saved in; `None` when the executable's directory is not known
    dir: Option<PathBuf>,
    step: Step,
    /// Where the chart was drawn in the current frame, in points: set by the chart, cleared before
    /// the panels are drawn; `None` while it is not drawn. The status bar, drawn first, sees the
    /// last frame's.
    pub(crate) chart_rect: Option<Rect>,
    /// The last screenshot's outcome and when it came (egui's clock, seconds)
    note: Option<(Outcome, f64)>,
}

impl Screenshots {
    /// Screenshots saved in `dir`, or none saved without it.
    pub(crate) fn new(dir: Option<PathBuf>) -> Self {
        Self {
            dir,
            step: Step::Idle,
            chart_rect: None,
            note: None,
        }
    }

    /// Whether a screenshot is under way, from the pick until it was copied or saved.
    pub(crate) fn busy(&self) -> bool {
        !matches!(self.step, Step::Idle)
    }

    /// What became of the last screenshot.
    #[cfg(test)]
    pub(crate) fn outcome(&self) -> Option<&Outcome> {
        self.note.as_ref().map(|(o, _)| o)
    }

    /// Ends the screenshot under way with `outcome` at `now` (egui's clock).
    fn finish(&mut self, req: &ShotRequest, outcome: Outcome, now: f64) {
        let (target, action) = (req.target.tag(), req.action.tag());
        match &outcome {
            Outcome::Copied => tracing::info!("gui.app: screenshot.copied target={target} name={}", req.stem),
            Outcome::Saved(path) => {
                tracing::info!("gui.app: screenshot.saved target={target} path=\"{}\"", path.display())
            }
            Outcome::Failed(why) => tracing::warn!(
                "gui.app: screenshot.failed target={target} action={action} name={} reason=\"{why:?}\"",
                req.stem
            ),
            // Not a screenshot's: noted by `open_dir` alone.
            Outcome::OpenFailed(e) => tracing::warn!(
                "gui.app: screenshot.failed target={target} action={action} name={} reason=\"{e}\"",
                req.stem
            ),
        }
        self.step = Step::Idle;
        self.note = Some((outcome, now));
    }
}

/// Does what was picked in the menu.
pub(crate) fn act(app: &mut TradingApp, picked: MenuPick, ctx: &Context) {
    match picked {
        MenuPick::Shot(target, action) => pick(app, target, action, ctx),
        MenuPick::OpenDir => open_dir(app, ctx, super::open_folder),
    }
}

/// Opens the folder screenshots are saved in with `open`, created first when missing; a failure
/// becomes the note. Nothing without the folder (the menu's button is greyed out then).
pub(crate) fn open_dir(app: &mut TradingApp, ctx: &Context, open: impl FnOnce(&Path) -> io::Result<()>) {
    let shots = &mut app.screenshots;
    let Some(dir) = shots.dir.clone() else {
        return;
    };
    match std::fs::create_dir_all(&dir).and_then(|()| open(&dir)) {
        Ok(()) => tracing::info!("gui.app: screenshot.folder.opened dir=\"{}\"", dir.display()),
        Err(e) => {
            tracing::warn!(
                "gui.app: screenshot.folder.open_failed dir=\"{}\" err=\"{e}\"",
                dir.display()
            );
            shots.note = Some((Outcome::OpenFailed(e.to_string()), ctx.input(|i| i.time)));
        }
    }
}

/// Picks a screenshot of `target` to `action`: the window is asked for its pixels once
/// [`WAIT_FRAMES`] more frames were drawn. Ignored while another is under way.
pub(crate) fn pick(app: &mut TradingApp, target: ShotTarget, action: ShotAction, ctx: &Context) {
    let shots = &mut app.screenshots;
    if shots.busy() {
        return;
    }
    let req = ShotRequest::new(target, action, app.chart.symbol.as_deref(), now_us());
    tracing::info!(
        "gui.app: screenshot.picked target={} action={} name={}",
        target.tag(),
        action.tag(),
        req.stem
    );
    if action == ShotAction::Save && shots.dir.is_none() {
        shots.finish(&req, Outcome::Failed(Failure::NoDir), ctx.input(|i| i.time));
        return;
    }
    shots.note = None;
    shots.step = Step::Waiting {
        req,
        frames: WAIT_FRAMES,
    };
    ctx.request_repaint();
}

/// At the start of a frame, before anything is drawn: takes the window's pixels asked for in the
/// last frame and copies or starts saving the screenshot, or takes the end of a saving.
pub(crate) fn begin_frame(app: &mut TradingApp, ctx: &Context) {
    let now = ctx.input(|i| i.time);
    let shots = &mut app.screenshots;
    match std::mem::replace(&mut shots.step, Step::Idle) {
        Step::Asked { req, chart, ppp, at } => {
            let image = ctx.input(|i| {
                i.events.iter().find_map(|e| match e {
                    Event::Screenshot { user_data, image, .. } if answers(user_data, &req) => Some(Arc::clone(image)),
                    _ => None,
                })
            });
            match image {
                Some(image) => take(shots, ctx, req, (chart, ppp), &image, now),
                None if now - at > REPLY_TIMEOUT_S => shots.finish(&req, Outcome::Failed(Failure::NoReply), now),
                None => {
                    shots.step = Step::Asked { req, chart, ppp, at };
                    ctx.request_repaint();
                }
            }
        }
        Step::Saving { req, done } => match done.try_recv() {
            Ok(Ok(path)) => shots.finish(&req, Outcome::Saved(path), now),
            Ok(Err(e)) => shots.finish(&req, Outcome::Failed(Failure::Io(e.to_string())), now),
            Err(TryRecvError::Empty) => shots.step = Step::Saving { req, done },
            Err(TryRecvError::Disconnected) => shots.finish(
                &req,
                Outcome::Failed(Failure::Io("the saving thread ended".into())),
                now,
            ),
        },
        other => shots.step = other,
    }
}

/// At the end of a frame, once everything is drawn: counts down the frames a pick waits, then asks
/// the window for the pixels of the frame just drawn.
pub(crate) fn end_frame(app: &mut TradingApp, ctx: &Context) {
    let shots = &mut app.screenshots;
    let Step::Waiting { req, frames } = &mut shots.step else {
        return;
    };
    if *frames > 0 {
        *frames -= 1;
        ctx.request_repaint();
        return;
    }
    let req = req.clone();
    let now = ctx.input(|i| i.time);
    if req.target == ShotTarget::Chart && shots.chart_rect.is_none() {
        shots.finish(&req, Outcome::Failed(Failure::NoChart), now);
        return;
    }
    ctx.send_viewport_cmd(ViewportCommand::Screenshot(UserData::new(req.clone())));
    shots.step = Step::Asked {
        req,
        chart: shots.chart_rect,
        ppp: ctx.pixels_per_point(),
        at: now,
    };
    ctx.request_repaint();
}

/// Whether the screenshot `user_data` came with is `req`.
fn answers(user_data: &UserData, req: &ShotRequest) -> bool {
    user_data.data.as_ref().and_then(|d| d.downcast_ref::<ShotRequest>()) == Some(req)
}

/// Takes the window's pixels `image` for `req`: crops the chart's part (drawn in `chart`, points, at
/// `ppp` pixels per point), then copies it or starts saving it.
fn take(
    shots: &mut Screenshots,
    ctx: &Context,
    req: ShotRequest,
    (chart, ppp): (Option<Rect>, f32),
    image: &ColorImage,
    now: f64,
) {
    let size = image.size;
    let rect = match req.target {
        ShotTarget::Window => Some(PixelRect::whole(size)).filter(|r| r.w > 0 && r.h > 0),
        ShotTarget::Chart => chart.and_then(|r| pixel_rect([r.min.x, r.min.y, r.max.x, r.max.y], ppp, size)),
    };
    let rgba = rect.map(|r| (crop_opaque(image.as_raw(), size[0], r), [r.w, r.h]));
    let Some((rgba, cut)) = rgba.filter(|(rgba, [w, h])| rgba.len() == w * h * 4) else {
        shots.finish(&req, Outcome::Failed(Failure::Empty), now);
        return;
    };
    match req.action {
        ShotAction::Copy => {
            ctx.copy_image(ColorImage::from_rgba_premultiplied(cut, &rgba));
            shots.finish(&req, Outcome::Copied, now);
        }
        ShotAction::Save => {
            let Some(dir) = shots.dir.clone() else {
                shots.finish(&req, Outcome::Failed(Failure::NoDir), now);
                return;
            };
            let (tx, done) = mpsc::channel();
            let (stem, waker) = (req.stem.clone(), ctx.clone());
            let spawned = std::thread::Builder::new().name("screenshot".into()).spawn(move || {
                let _ = tx.send(save_png(&dir, &stem, cut, &rgba));
                waker.request_repaint();
            });
            match spawned {
                Ok(_) => shots.step = Step::Saving { req, done },
                Err(e) => shots.finish(&req, Outcome::Failed(Failure::Io(e.to_string())), now),
            }
        }
    }
}

/// The screenshot button with its menu, and left of it the note on the last screenshot (the
/// status bar lays out its right part from the right). Returns what was picked.
pub(crate) fn menu(ui: &mut Ui, t: &Texts, shots: &Screenshots) -> Option<MenuPick> {
    let mut pick = None;
    let chart_drawn = shots.chart_rect.is_some();
    ui.add_enabled_ui(!shots.busy(), |ui| {
        ui.menu_button(t.shot, |ui| {
            // The App's own button look: a menu leaves inactive buttons without fill or frame.
            let style = ui.ctx().style();
            ui.style_mut().visuals.widgets = style.visuals.widgets.clone();
            ui.style_mut().spacing.button_padding = style.spacing.button_padding;
            // A grid's cells and a horizontal row keep a button around its text, where the
            // menu's own layout would stretch it to the menu's width.
            Grid::new("shot_menu")
                .num_columns(3)
                .spacing([8.0, 4.0])
                .show(ui, |ui| {
                    for (target, name, enabled) in [
                        (ShotTarget::Window, t.shot_window, true),
                        (ShotTarget::Chart, t.shot_chart, chart_drawn),
                    ] {
                        ui.add_enabled(enabled, Label::new(name));
                        for (action, text) in [(ShotAction::Copy, t.copy), (ShotAction::Save, t.shot_save)] {
                            if ui.add_enabled(enabled, Button::new(text)).clicked() {
                                pick = Some(MenuPick::Shot(target, action));
                                ui.close();
                            }
                        }
                        ui.end_row();
                    }
                });
            let open = ui
                .horizontal(|ui| ui.add_enabled(shots.dir.is_some(), Button::new(t.shot_open_dir)))
                .inner;
            if open.on_disabled_hover_text(t.shot_no_dir).clicked() {
                pick = Some(MenuPick::OpenDir);
                ui.close();
            }
        });
    });
    if let Some((outcome, at)) = &shots.note {
        let stays = if matches!(outcome, Outcome::Failed(_) | Outcome::OpenFailed(_)) {
            FAILED_NOTE_S
        } else {
            NOTE_S
        };
        let left = at + stays - ui.input(|i| i.time);
        if left > 0.0 {
            let (text, color) = note_text(t, outcome);
            let shown = ui.label(RichText::new(text).small().color(color));
            if let Outcome::Saved(path) = outcome {
                shown.on_hover_text(path.display().to_string());
            }
            ui.ctx().request_repaint_after_secs(left as f32);
        }
    }
    pick
}

/// The note on `outcome` and its colour.
pub(crate) fn note_text(t: &Texts, outcome: &Outcome) -> (String, Color32) {
    match outcome {
        Outcome::Copied => (t.shot_copied.to_string(), theme::HINT),
        Outcome::Saved(path) => {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            (t.shot_saved.replace("{file}", &name), theme::HINT)
        }
        Outcome::Failed(why) => {
            let reason = match why {
                Failure::NoDir => t.shot_no_dir.to_string(),
                Failure::NoChart => t.shot_no_chart.to_string(),
                Failure::NoReply => t.shot_no_reply.to_string(),
                Failure::Empty => t.shot_empty.to_string(),
                Failure::Io(e) => e.clone(),
            };
            (t.shot_failed.replace("{reason}", &reason), theme::WARN)
        }
        Outcome::OpenFailed(e) => (t.shot_open_failed.replace("{reason}", e), theme::WARN),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{EN, ZH_CN};

    #[test]
    fn the_note_says_what_became_of_the_screenshot() {
        let saved = Outcome::Saved(Path::new("C:/kunlun/screenshots").join("600519_20261117_143025.png"));
        assert_eq!(
            note_text(&ZH_CN, &saved),
            ("已保存 600519_20261117_143025.png".to_string(), theme::HINT)
        );
        assert_eq!(note_text(&EN, &saved).0, "Saved 600519_20261117_143025.png");
        assert_eq!(note_text(&ZH_CN, &Outcome::Copied).0, "已复制到剪贴板");
        assert_eq!(
            note_text(&ZH_CN, &Outcome::Failed(Failure::NoChart)),
            ("截图失败：价格走势未显示".to_string(), theme::WARN)
        );
        assert_eq!(
            note_text(&EN, &Outcome::Failed(Failure::NoReply)).0,
            "Screenshot failed: the window sent no image"
        );
        assert_eq!(
            note_text(&ZH_CN, &Outcome::Failed(Failure::Io("拒绝访问。 (os error 5)".into()))).0,
            "截图失败：拒绝访问。 (os error 5)"
        );
        let unopened = Outcome::OpenFailed("系统找不到指定的文件。 (os error 2)".into());
        assert_eq!(
            note_text(&ZH_CN, &unopened),
            (
                "无法打开保存目录：系统找不到指定的文件。 (os error 2)".to_string(),
                theme::WARN
            )
        );
        assert_eq!(
            note_text(&EN, &Outcome::OpenFailed("x".into())).0,
            "Could not open the save folder: x"
        );
    }

    #[test]
    fn screenshots_are_saved_next_to_the_executable() {
        assert_eq!(
            dir_in(Path::new("C:/kunlun")),
            Path::new("C:/kunlun").join("screenshots")
        );
    }
}
