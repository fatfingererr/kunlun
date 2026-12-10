//! Stills that stand in for the calm loop: the eyes that follow the pointer over the chart
//! ([`super::gaze`]) and the hand that points at a price set on it ([`super::point`]).
//!
//! A still is the first frame of `idle_calm` with a little of the figure moved, so the animation
//! goes back to its first frame when the face returns to it.
//!
//! * [`ChartArea`], [`band_of`]: where the chart is and which band of its height a point is in.
//! * [`StillGate`], [`may_show`]: whether a still may stand in for the face.
//! * [`Crossfade`]: the crossfades between the animation and the stills, pure with the clock as an
//!   argument. The picture underneath is drawn opaque and the new one fades in on top, as the
//!   player does with clips; while a still holds nothing moves and no frame is asked for.
//! * [`StillSet`], [`still_path`], [`set_paths`], [`decode_set`], [`StillsLoader`], [`upload_set`]:
//!   the files of a set in the pack, decoded on a thread and uploaded as textures.
//!
//! A pack without a complete set at the clips' scale goes without what the set shows; that is not
//! an error.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, TryRecvError};
use std::time::Duration;

use egui::{ColorImage, LayerId, Pos2, Rect};

use super::gaze;
use super::loader::{Scale, Uploader};
use super::manifest::ClipId;
use super::player::{repaint_delay as clip_repaint_delay, DrawPlan};
use super::point;

/// One set of stills in the pack.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum StillSet {
    /// The eyes that follow the pointer: `gaze/gaze_<1..5>@<1x|2x>.png`
    Gaze,
    /// The hand that points at a price: `point/point_<01..10>@<1x|2x>.png`
    Point,
}

impl StillSet {
    /// Every set.
    pub const ALL: [StillSet; 2] = [StillSet::Gaze, StillSet::Point];

    /// The set's folder in the pack, the start of its file names and its word in the log.
    pub fn name(self) -> &'static str {
        match self {
            StillSet::Gaze => gaze::GAZE_DIR,
            StillSet::Point => point::POINT_DIR,
        }
    }

    /// The number of stills, one per band of the chart.
    pub fn count(self) -> u8 {
        match self {
            StillSet::Gaze => gaze::BANDS,
            StillSet::Point => point::BANDS,
        }
    }

    /// The name of the still of band `n` (1 at the top) at `scale`, without its extension:
    /// `gaze_1@1x`, `point_01@1x`.
    pub fn tag(self, n: u8, scale: Scale) -> String {
        match self {
            StillSet::Gaze => format!("gaze_{n}@{}", scale.tag()),
            StillSet::Point => format!("point_{n:02}@{}", scale.tag()),
        }
    }
}

/// The file of the still of band `n` of `set` at `scale` inside the pack folder `dir`.
pub fn still_path(dir: &Path, set: StillSet, n: u8, scale: Scale) -> PathBuf {
    dir.join(set.name()).join(format!("{}.png", set.tag(n, scale)))
}

/// The files of `set` at `scale`, top band first, when every one of them is there.
pub fn set_paths(dir: &Path, set: StillSet, scale: Scale) -> Option<Vec<PathBuf>> {
    let paths: Vec<PathBuf> = (1..=set.count()).map(|n| still_path(dir, set, n, scale)).collect();
    paths.iter().all(|p| p.is_file()).then_some(paths)
}

/// Where the chart is on screen: its rectangle and the layer it is drawn on.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChartArea {
    pub rect: Rect,
    pub layer: LayerId,
}

/// The band of the chart `chart` that `pos` is in when its height is cut into `bands` equal parts,
/// 1 at the top to `bands` at the bottom. `None` off the chart, without a position, or without a
/// chart of any size.
pub fn band_of(chart: Option<Rect>, pos: Option<Pos2>, bands: u8) -> Option<u8> {
    let (chart, pos) = (chart?, pos?);
    if bands == 0 || chart.width() <= 0.0 || chart.height() <= 0.0 || !chart.contains(pos) {
        return None;
    }
    let fraction = (pos.y - chart.top()) / chart.height();
    let band = (fraction * f32::from(bands)).floor().clamp(0.0, f32::from(bands - 1)) as u8;
    Some(band + 1)
}

/// What decides whether a still may stand in for the face.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StillGate {
    /// The loop clip the state asks for, a clip held by hand included
    pub loop_clip: ClipId,
    /// The clip the player shows
    pub playing: Option<ClipId>,
    /// The player is fading from one clip to another
    pub player_fading: bool,
    /// Events that wait for their one-shot clip
    pub waiting: usize,
    /// A chat reply is streaming
    pub chatting: bool,
    /// A decision round is running
    pub deciding: bool,
    /// A loop clip is held on screen by hand
    pub forced: bool,
    /// The figure is hidden
    pub hidden: bool,
}

/// Whether the face is the calm loop and nothing is about to change it: `idle_calm` is asked for
/// and plays alone, no one-shot clip plays or waits, she neither talks nor thinks, and the figure
/// is shown without a clip held by hand.
pub fn may_show(g: &StillGate) -> bool {
    !g.hidden
        && !g.forced
        && !g.chatting
        && !g.deciding
        && g.waiting == 0
        && g.loop_clip == ClipId::IdleCalm
        && g.playing == Some(ClipId::IdleCalm)
        && !g.player_fading
}

/// One picture of the face.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pic {
    /// The clips of the player
    Animation,
    /// The still of the eyes looking at a band, 1 to 5
    Gaze(u8),
    /// The still of the hand pointing at a band, 1 to 10
    Point(u8),
}

impl Pic {
    /// The set and the band of a still; `None` for the animation.
    pub fn still(self) -> Option<(StillSet, u8)> {
        match self {
            Pic::Animation => None,
            Pic::Gaze(n) => Some((StillSet::Gaze, n)),
            Pic::Point(n) => Some((StillSet::Point, n)),
        }
    }
}

/// One picture to draw, with its opacity from 0 to 1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FaceLayer {
    pub pic: Pic,
    pub alpha: f32,
}

/// What the face is made of now.
#[derive(Debug, Clone, PartialEq)]
pub struct FacePlan {
    /// The pictures from the bottom up: one, or two while a crossfade runs
    pub layers: Vec<FaceLayer>,
    /// A crossfade runs: draw again at once
    pub fading: bool,
}

impl Default for FacePlan {
    fn default() -> Self {
        FacePlan {
            layers: vec![FaceLayer {
                pic: Pic::Animation,
                alpha: 1.0,
            }],
            fading: false,
        }
    }
}

impl FacePlan {
    /// Whether the animation is among the pictures.
    pub fn shows_animation(&self) -> bool {
        self.layers.iter().any(|l| l.pic == Pic::Animation)
    }

    /// The picture on top.
    pub fn top(&self) -> Option<Pic> {
        self.layers.last().map(|l| l.pic)
    }
}

/// How long egui may sleep before the next frame of the face `face` over the animation's `plan`:
/// `None` (draw continuously) during a crossfade, else the animation's own schedule while it is on
/// screen and the longest sleep while a still hides it, cut to `deadline_in_s`, the seconds until
/// the face is due to change, when there is such a time.
pub fn repaint_delay(
    face: &FacePlan,
    plan: &DrawPlan,
    predicted_dt: f32,
    deadline_in_s: Option<f64>,
) -> Option<Duration> {
    if face.fading {
        return None;
    }
    let (own, fading) = if face.shows_animation() {
        (plan.next_in_s, plan.fading)
    } else {
        (None, false)
    };
    let next_in_s = match (own, deadline_in_s) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    };
    clip_repaint_delay(
        &DrawPlan {
            layers: Vec::new(),
            next_in_s,
            fading,
        },
        predicted_dt,
    )
}

/// A crossfade: the picture that stays opaque underneath, when it began and the opacity the
/// picture on top began with.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Fade {
    under: Pic,
    since: f64,
    from: f32,
}

/// The picture the face turns to and the crossfade on its way there.
#[derive(Debug, Clone, PartialEq)]
pub struct Crossfade {
    top: Pic,
    fade: Option<Fade>,
}

impl Default for Crossfade {
    fn default() -> Self {
        Crossfade {
            top: Pic::Animation,
            fade: None,
        }
    }
}

/// The length of a crossfade from `under` to `top`: [`point::FADE_S`] when a pointing still is
/// either side, as the arm moves; else [`gaze::FADE_TO_ANIMATION_S`] back to the animation and
/// [`gaze::FADE_TO_STILL_S`] to a still of the eyes.
fn fade_s(under: Pic, top: Pic) -> f64 {
    if matches!(under, Pic::Point(_)) || matches!(top, Pic::Point(_)) {
        point::FADE_S
    } else if top == Pic::Animation {
        gaze::FADE_TO_ANIMATION_S
    } else {
        gaze::FADE_TO_STILL_S
    }
}

impl Crossfade {
    /// The opacity of the picture on top at `now`.
    fn alpha(&self, now: f64) -> f32 {
        match self.fade {
            None => 1.0,
            Some(f) => {
                let length = fade_s(f.under, self.top);
                if length <= 0.0 {
                    return 1.0;
                }
                (f64::from(f.from) + (now - f.since) / length).clamp(0.0, 1.0) as f32
            }
        }
    }

    /// The picture the face turns to.
    pub fn target(&self) -> Pic {
        self.top
    }

    /// Whether a still is on screen at `now`, or on its way on or off: the animation then stays on
    /// `idle_calm` and the events wait.
    pub fn holds(&self, now: f64) -> bool {
        self.top != Pic::Animation || self.alpha(now) < 1.0
    }

    /// Turns the face at `now` toward `want`, a still or the animation.
    ///
    /// A turn back to the picture underneath runs the same crossfade backwards, so nothing jumps;
    /// any other turn during a crossfade keeps the more visible of the two pictures underneath.
    /// Returns whether the animation should start again from its first frame: it comes back from
    /// behind stills that hid it completely.
    pub fn turn(&mut self, want: Pic, now: f64) -> bool {
        if want == self.top {
            return false;
        }
        let alpha = self.alpha(now);
        let running = self.fade.filter(|_| alpha < 1.0);
        let animation_seen = self.top == Pic::Animation || running.is_some_and(|f| f.under == Pic::Animation);
        let (under, from) = match running {
            Some(f) if f.under == want => (self.top, 1.0 - alpha),
            Some(f) if alpha < 0.5 => (f.under, 0.0),
            _ => (self.top, 0.0),
        };
        self.fade = Some(Fade {
            under,
            since: now,
            from,
        });
        self.top = want;
        want == Pic::Animation && !animation_seen
    }

    /// The pictures to draw at `now`; a crossfade that is over is forgotten.
    pub fn frame(&mut self, now: f64) -> FacePlan {
        let alpha = self.alpha(now);
        match self.fade {
            Some(f) if alpha < 1.0 => FacePlan {
                layers: vec![
                    FaceLayer {
                        pic: f.under,
                        alpha: 1.0,
                    },
                    FaceLayer { pic: self.top, alpha },
                ],
                fading: true,
            },
            _ => {
                self.fade = None;
                FacePlan {
                    layers: vec![FaceLayer {
                        pic: self.top,
                        alpha: 1.0,
                    }],
                    fading: false,
                }
            }
        }
    }
}

/// The stills of a set decoded, top band first.
pub struct DecodedStills {
    pub images: Vec<ColorImage>,
    /// What the stills take as textures
    pub bytes: usize,
}

/// Decodes the stills of `set` at `paths`, top band first. There must be one per band, every still
/// must decode and all must have one size.
pub fn decode_set(set: StillSet, paths: &[PathBuf]) -> Result<DecodedStills, String> {
    if paths.len() != usize::from(set.count()) {
        return Err(format!("{} stills, not {}", paths.len(), set.count()));
    }
    let mut images: Vec<ColorImage> = Vec::with_capacity(paths.len());
    let mut bytes = 0usize;
    for path in paths {
        let image = image::open(path)
            .map_err(|e| format!("{e} ({})", path.display()))?
            .to_rgba8();
        let size = [
            usize::try_from(image.width()).map_err(|e| e.to_string())?,
            usize::try_from(image.height()).map_err(|e| e.to_string())?,
        ];
        if let Some(first) = images.first() {
            if first.size != size {
                return Err(format!(
                    "{} is {}x{}, the first still is {}x{}",
                    path.display(),
                    size[0],
                    size[1],
                    first.size[0],
                    first.size[1]
                ));
            }
        }
        bytes += size[0] * size[1] * 4;
        images.push(ColorImage::from_rgba_unmultiplied(size, image.as_raw()));
    }
    Ok(DecodedStills { images, bytes })
}

/// The answer of a [`StillsLoader`]: the stills, or the reason they could not be read.
pub type LoadedStills = Result<DecodedStills, String>;

/// Decodes one set of stills on a thread of its own and wakes the window when it is done.
pub struct StillsLoader {
    rx: mpsc::Receiver<LoadedStills>,
}

impl StillsLoader {
    /// Starts decoding the stills of `set` at `paths` on the thread `kunlun-chan-<set>`; `waker` is
    /// called when they are decoded or failed.
    pub fn new(set: StillSet, paths: Vec<PathBuf>, waker: impl Fn() + Send + 'static) -> Self {
        let (tx, rx) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name(format!("kunlun-chan-{}", set.name()))
            .spawn(move || {
                if tx.send(decode_set(set, &paths)).is_ok() {
                    waker();
                }
            });
        if let Err(e) = spawned {
            tracing::warn!("chan.character: {}.thread.failed err=\"{e}\"", set.name());
        }
        StillsLoader { rx }
    }

    /// The answer, once there is one.
    pub fn try_recv(&self) -> Option<LoadedStills> {
        match self.rx.try_recv() {
            Ok(answer) => Some(answer),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err("the decoding thread stopped".to_string())),
        }
    }
}

/// The stills of a set as textures, top band first.
pub struct Stills<T> {
    stills: Vec<T>,
    bytes: usize,
}

impl<T> Stills<T> {
    /// The still of band `n`, from 1.
    pub fn get(&self, n: u8) -> Option<&T> {
        self.stills.get(usize::from(n).checked_sub(1)?)
    }

    /// The number of stills.
    pub fn len(&self) -> usize {
        self.stills.len()
    }

    /// Whether there is no still.
    pub fn is_empty(&self) -> bool {
        self.stills.is_empty()
    }

    /// What the textures take, in bytes.
    pub fn bytes(&self) -> usize {
        self.bytes
    }
}

/// Uploads the decoded stills of `set` as `kunlun_chan_<set>_<band>`; the pictures are dropped as
/// they go.
pub fn upload_set<U: Uploader>(set: StillSet, d: DecodedStills, uploader: &mut U) -> Stills<U::Tex> {
    let stills = d
        .images
        .into_iter()
        .enumerate()
        .map(|(i, image)| uploader.upload(&format!("kunlun_chan_{}_{}", set.name(), i + 1), image))
        .collect();
    Stills { stills, bytes: d.bytes }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::character::loader::CountingUploader;

    #[test]
    fn a_still_may_show_only_while_the_face_is_the_calm_loop_alone() {
        assert!(may_show(&calm()));
        for (why, gate) in [
            (
                "another base",
                StillGate {
                    loop_clip: ClipId::IdleTense,
                    ..calm()
                },
            ),
            (
                "talking",
                StillGate {
                    loop_clip: ClipId::Talking,
                    chatting: true,
                    ..calm()
                },
            ),
            (
                "chatting",
                StillGate {
                    chatting: true,
                    ..calm()
                },
            ),
            (
                "deciding",
                StillGate {
                    deciding: true,
                    ..calm()
                },
            ),
            (
                "a one-shot clip plays",
                StillGate {
                    playing: Some(ClipId::Happy),
                    ..calm()
                },
            ),
            ("an event waits", StillGate { waiting: 1, ..calm() }),
            (
                "the player fades",
                StillGate {
                    player_fading: true,
                    ..calm()
                },
            ),
            (
                "nothing plays",
                StillGate {
                    playing: None,
                    ..calm()
                },
            ),
            ("a clip held by hand", StillGate { forced: true, ..calm() }),
            ("hidden", StillGate { hidden: true, ..calm() }),
        ] {
            assert!(!may_show(&gate), "{why}");
        }
    }

    pub(crate) fn calm() -> StillGate {
        StillGate {
            loop_clip: ClipId::IdleCalm,
            playing: Some(ClipId::IdleCalm),
            player_fading: false,
            waiting: 0,
            chatting: false,
            deciding: false,
            forced: false,
            hidden: false,
        }
    }

    fn layers(plan: &FacePlan) -> Vec<(Pic, f32)> {
        plan.layers
            .iter()
            .map(|l| (l.pic, (l.alpha * 100.0).round() / 100.0))
            .collect()
    }

    #[test]
    fn the_gaze_fades_a_still_in_over_the_animation_and_then_holds_it() {
        let mut g = Crossfade::default();
        assert_eq!(layers(&g.frame(0.0)), vec![(Pic::Animation, 1.0)]);
        assert!(!g.holds(0.0));
        assert!(!g.turn(Pic::Animation, 0.5), "already the animation");
        assert!(
            !g.turn(Pic::Gaze(2), 1.0),
            "the animation is not restarted on the way to a still"
        );
        assert!(g.holds(1.0));
        let start = g.frame(1.0);
        assert!(start.fading);
        assert_eq!(layers(&start), vec![(Pic::Animation, 1.0), (Pic::Gaze(2), 0.0)]);
        assert_eq!(layers(&g.frame(1.06)), vec![(Pic::Animation, 1.0), (Pic::Gaze(2), 0.5)]);
        let held = g.frame(1.121);
        assert!(!held.fading);
        assert_eq!(layers(&held), vec![(Pic::Gaze(2), 1.0)]);
        assert!(!held.shows_animation());
        assert_eq!(held.top(), Some(Pic::Gaze(2)));
        // The same band again changes nothing.
        assert!(!g.turn(Pic::Gaze(2), 5.0));
        assert_eq!(layers(&g.frame(5.0)), vec![(Pic::Gaze(2), 1.0)]);
        assert!(g.holds(5.0));
    }

    #[test]
    fn a_new_band_crossfades_between_the_stills() {
        let mut g = Crossfade::default();
        g.turn(Pic::Gaze(1), 0.0);
        g.frame(1.0);
        assert!(!g.turn(Pic::Gaze(4), 2.0));
        let mid = g.frame(2.06);
        assert!(mid.fading);
        assert_eq!(layers(&mid), vec![(Pic::Gaze(1), 1.0), (Pic::Gaze(4), 0.5)]);
        assert_eq!(layers(&g.frame(2.121)), vec![(Pic::Gaze(4), 1.0)]);
        // Bands crossed quickly: the more visible picture stays underneath.
        g.turn(Pic::Gaze(3), 3.0);
        g.turn(Pic::Gaze(2), 3.03);
        assert_eq!(layers(&g.frame(3.03)), vec![(Pic::Gaze(4), 1.0), (Pic::Gaze(2), 0.0)]);
        g.turn(Pic::Gaze(1), 3.12);
        assert_eq!(layers(&g.frame(3.12)), vec![(Pic::Gaze(2), 1.0), (Pic::Gaze(1), 0.0)]);
    }

    #[test]
    fn leaving_the_still_fades_back_to_the_animation_from_its_first_frame() {
        let mut g = Crossfade::default();
        g.turn(Pic::Gaze(5), 0.0);
        g.frame(0.5);
        // An event, talking or the pointer leaving: back to the animation, restarted.
        assert!(g.turn(Pic::Animation, 1.0), "the animation was hidden: it starts again");
        assert!(g.holds(1.0));
        let mid = g.frame(1.075);
        assert!(mid.fading);
        assert_eq!(layers(&mid), vec![(Pic::Gaze(5), 1.0), (Pic::Animation, 0.5)]);
        assert!(g.holds(1.149));
        assert!(!g.holds(1.151), "the change goes on once the animation is back");
        let back = g.frame(1.151);
        assert_eq!(layers(&back), vec![(Pic::Animation, 1.0)]);
        assert!(!back.fading);
        assert_eq!(g.target(), Pic::Animation);
    }

    #[test]
    fn a_turn_back_during_a_crossfade_runs_it_backwards_without_a_jump() {
        let mut g = Crossfade::default();
        g.turn(Pic::Gaze(3), 0.0);
        // A quarter of the still shows over the animation.
        assert!(
            !g.turn(Pic::Animation, 0.03),
            "the animation is still on screen: no restart"
        );
        assert_eq!(
            layers(&g.frame(0.03)),
            vec![(Pic::Gaze(3), 1.0), (Pic::Animation, 0.75)]
        );
        // The rest of the way back takes a quarter of the fade to the animation.
        assert_eq!(
            layers(&g.frame(0.031 + 0.25 * gaze::FADE_TO_ANIMATION_S)),
            vec![(Pic::Animation, 1.0)]
        );
        // A still half faded out turns back the same way.
        g.turn(Pic::Gaze(1), 1.0);
        g.frame(2.0);
        g.turn(Pic::Animation, 3.0);
        g.turn(Pic::Gaze(1), 3.0 + 0.5 * gaze::FADE_TO_ANIMATION_S);
        assert_eq!(
            layers(&g.frame(3.0 + 0.5 * gaze::FADE_TO_ANIMATION_S)),
            vec![(Pic::Animation, 1.0), (Pic::Gaze(1), 0.5)]
        );
    }

    #[test]
    fn every_crossfade_to_or_from_a_pointing_still_takes_the_pointing_fade() {
        let half = point::FADE_S / 2.0;
        // Onto a pointing still, from the animation and from a still of the eyes.
        let mut g = Crossfade::default();
        assert!(!g.turn(Pic::Point(4), 1.0));
        assert_eq!(
            layers(&g.frame(1.0 + half)),
            vec![(Pic::Animation, 1.0), (Pic::Point(4), 0.5)]
        );
        assert_eq!(
            layers(&g.frame(1.0 + point::FADE_S + 0.001)),
            vec![(Pic::Point(4), 1.0)]
        );
        let mut from_eyes = Crossfade::default();
        from_eyes.turn(Pic::Gaze(2), 0.0);
        from_eyes.frame(1.0);
        from_eyes.turn(Pic::Point(9), 2.0);
        assert_eq!(
            layers(&from_eyes.frame(2.0 + half)),
            vec![(Pic::Gaze(2), 1.0), (Pic::Point(9), 0.5)]
        );
        // Between two of them.
        g.turn(Pic::Point(7), 3.0);
        assert_eq!(
            layers(&g.frame(3.0 + half)),
            vec![(Pic::Point(4), 1.0), (Pic::Point(7), 0.5)]
        );
        g.frame(4.0);
        // Off one, to the eyes and back to the animation, restarted.
        let mut to_eyes = g.clone();
        to_eyes.turn(Pic::Gaze(3), 5.0);
        assert_eq!(
            layers(&to_eyes.frame(5.0 + half)),
            vec![(Pic::Point(7), 1.0), (Pic::Gaze(3), 0.5)]
        );
        assert!(g.turn(Pic::Animation, 5.0), "the animation was hidden: it starts again");
        assert_eq!(
            layers(&g.frame(5.0 + half)),
            vec![(Pic::Point(7), 1.0), (Pic::Animation, 0.5)]
        );
        assert!(g.holds(5.0 + point::FADE_S - 0.001));
        assert!(!g.holds(5.0 + point::FADE_S + 0.001));
        assert_eq!(Pic::Point(7).still(), Some((StillSet::Point, 7)));
        assert_eq!(Pic::Gaze(3).still(), Some((StillSet::Gaze, 3)));
        assert_eq!(Pic::Animation.still(), None);
    }

    #[test]
    fn frames_are_asked_for_only_while_a_crossfade_runs_or_the_animation_shows() {
        let plan = DrawPlan {
            layers: vec![],
            next_in_s: Some(0.08),
            fading: false,
        };
        let mut g = Crossfade::default();
        let animation = g.frame(0.0);
        let d = repaint_delay(&animation, &plan, 0.0, None).unwrap();
        assert!((d.as_secs_f64() - 0.08).abs() < 1e-9, "{d:?}");
        let fading_clips = DrawPlan {
            fading: true,
            ..plan.clone()
        };
        assert_eq!(repaint_delay(&animation, &fading_clips, 0.0, None), None);
        g.turn(Pic::Gaze(2), 1.0);
        assert_eq!(
            repaint_delay(&g.frame(1.05), &plan, 0.0, Some(3.0)),
            None,
            "the crossfade draws on"
        );
        let held = g.frame(2.0);
        assert_eq!(
            repaint_delay(&held, &plan, 0.0, None),
            Some(Duration::from_secs(1)),
            "a still asks for no frame of its own; only the longest sleep is kept"
        );
        assert_eq!(
            repaint_delay(&held, &fading_clips, 0.0, None),
            Some(Duration::from_secs(1)),
            "the clips under a still do not draw on"
        );
        // A still that is due to give way wakes the window then, not before.
        let d = repaint_delay(&held, &plan, 0.01, Some(0.4)).unwrap();
        assert!((d.as_secs_f64() - 0.41).abs() < 1e-9, "{d:?}");
        assert_eq!(
            repaint_delay(&held, &plan, 0.0, Some(4.5)),
            Some(Duration::from_secs(1)),
            "a far deadline keeps the longest sleep"
        );
        let d = repaint_delay(&animation, &plan, 0.0, Some(0.05)).unwrap();
        assert!((d.as_secs_f64() - 0.05).abs() < 1e-9, "{d:?}");
    }

    /// A still of `size` for band `n` of `set` in `dir`: a transparent corner and an opaque rest.
    pub(crate) fn write_still(dir: &Path, set: StillSet, n: u8, scale: Scale, size: u32) {
        let mut image = image::RgbaImage::from_pixel(size, size, image::Rgba([200, 100, 50, 255]));
        image.put_pixel(0, 0, image::Rgba([0, 0, 0, 0]));
        let path = still_path(dir, set, n, scale);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        image.save(path).unwrap();
    }

    #[test]
    fn a_set_is_found_only_when_all_its_stills_are_there_at_the_scale() {
        for (set, first) in [(StillSet::Gaze, "gaze_1@1x.png"), (StillSet::Point, "point_01@1x.png")] {
            let dir = tempfile::tempdir().unwrap();
            assert_eq!(set_paths(dir.path(), set, Scale::X1), None, "no folder");
            for n in 1..=set.count() {
                write_still(dir.path(), set, n, Scale::X1, 8);
            }
            let paths = set_paths(dir.path(), set, Scale::X1).unwrap();
            assert_eq!(paths.len(), usize::from(set.count()));
            assert_eq!(paths[0], dir.path().join(set.name()).join(first), "the top band first");
            assert_eq!(set_paths(dir.path(), set, Scale::X2), None, "no 2x stills");
            std::fs::remove_file(still_path(dir.path(), set, 3, Scale::X1)).unwrap();
            assert_eq!(set_paths(dir.path(), set, Scale::X1), None, "one missing");
        }
        assert_eq!(StillSet::Point.tag(10, Scale::X2), "point_10@2x");
        assert_eq!(StillSet::Gaze.tag(5, Scale::X2), "gaze_5@2x");
    }

    /// The answer of `loader`, waited for.
    fn wait(loader: &StillsLoader) -> LoadedStills {
        let started = std::time::Instant::now();
        loop {
            if let Some(answer) = loader.try_recv() {
                return answer;
            }
            assert!(started.elapsed().as_secs() < 10, "the stills were not decoded");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    #[test]
    fn a_set_decodes_on_its_thread_and_uploads_as_five_textures() {
        let dir = tempfile::tempdir().unwrap();
        let set = StillSet::Gaze;
        for band in 1..=set.count() {
            write_still(dir.path(), set, band, Scale::X1, 8);
        }
        let paths = set_paths(dir.path(), set, Scale::X1).unwrap();
        let woken = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let w = woken.clone();
        let loader = StillsLoader::new(set, paths.clone(), move || {
            w.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        });
        let decoded = wait(&loader).unwrap();
        assert_eq!(decoded.images.len(), 5);
        assert_eq!(decoded.bytes, 5 * 8 * 8 * 4);
        assert!(decoded.images.iter().all(|i| i.size == [8, 8]));
        assert_eq!(decoded.images[0].pixels[0].a(), 0, "the alpha is kept");
        // The thread wakes the window once and ends; nothing more comes.
        let stopped = wait(&loader).err().unwrap();
        assert!(stopped.contains("stopped"), "{stopped}");
        assert_eq!(woken.load(std::sync::atomic::Ordering::SeqCst), 1);
        let mut up = CountingUploader::default();
        let stills = upload_set(set, decoded, &mut up);
        assert_eq!(up.frames, 5);
        assert_eq!(stills.bytes(), 5 * 8 * 8 * 4);
        assert_eq!(stills.len(), 5);
        assert!(!stills.is_empty());
        assert!((1..=set.count()).all(|b| stills.get(b).is_some()));
        assert!(stills.get(0).is_none() && stills.get(6).is_none());

        // A still of another size, or a file that is not a picture, fails the set.
        write_still(dir.path(), set, 4, Scale::X1, 9);
        let e = decode_set(set, &paths).err().unwrap();
        assert!(e.contains("9x9, the first still is 8x8"), "{e}");
        std::fs::write(&paths[1], b"not a png").unwrap();
        let e = decode_set(set, &paths).err().unwrap();
        assert!(e.contains("gaze_2@1x.png"), "{e}");
        assert!(decode_set(set, &paths[..4]).is_err(), "four stills are not a set");
    }

    #[test]
    fn a_pointing_set_decodes_as_ten_textures() {
        let dir = tempfile::tempdir().unwrap();
        let set = StillSet::Point;
        for band in 1..=set.count() {
            write_still(dir.path(), set, band, Scale::X2, 6);
        }
        let paths = set_paths(dir.path(), set, Scale::X2).unwrap();
        let decoded = wait(&StillsLoader::new(set, paths.clone(), || {})).unwrap();
        assert_eq!(decoded.images.len(), 10);
        assert_eq!(decoded.bytes, 10 * 6 * 6 * 4);
        let mut up = CountingUploader::default();
        let stills = upload_set(set, decoded, &mut up);
        assert_eq!((up.frames, stills.len()), (10, 10));
        assert!(stills.get(10).is_some() && stills.get(11).is_none());
        // Five stills are a gaze set, not a pointing one.
        let e = decode_set(set, &paths[..5]).err().unwrap();
        assert_eq!(e, "5 stills, not 10");
    }
}
