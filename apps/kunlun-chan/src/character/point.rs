//! The hand that points at a price set on the chart.
//!
//! A right click on the chart puts the price under the pointer into the order form, and a double
//! right click into the replace form. When such a click is released over the chart while her face
//! is the calm loop, she points with her left hand, at the right of the screen, toward the height
//! of the click: the chart is cut into ten bands from top to bottom, and the still of the click's
//! band stands in for the animation for [`HOLD_S`], then the face fades back. A still is the first
//! frame of `idle_calm` with the arm and the eyes moved, the fingertip near the middle of its band.
//!
//! Pointing goes before the eyes that follow the pointer ([`super::gaze`]). Anything that would
//! change the face ends it early, as it ends a gaze: an event, talking, thinking, another loop
//! clip, a clip held by hand or the figure hidden. A right click while she is busy is not kept for
//! later.
//!
//! * [`right_click`]: where a right click was released this frame. [`clicked_band`]: the band it
//!   points at, when it was on the chart with nothing above it.
//! * [`Hand`]: the band she points at and until when, pure with the clock as an argument.
//! * [`still_path`]: the files of `point/` in the pack. They are shown, crossfaded, loaded and
//!   checked as one set of [`super::still`].
//!
//! The program can ask for the hand too ([`Hand::hold`]): she points at a band until she is told to
//! stop ([`Hand::release`]), a right click meanwhile does not move her hand, and nothing of the face
//! but a hidden figure or a clip held by hand gets in its way. A pack without the ten stills at the
//! clips' scale has no pointing; that is not an error.

use std::path::{Path, PathBuf};

use egui::{InputState, LayerId, PointerButton, Pos2, Rect};

use super::loader::Scale;
use super::still::{self, ChartArea, StillSet};

/// Folder of the stills inside the pack's folder.
pub const POINT_DIR: &str = "point";
/// Number of bands, and of stills.
pub const BANDS: u8 = 10;
/// How long she points after a right click, in seconds.
pub const HOLD_S: f64 = 5.0;
/// Length of every crossfade to or from a pointing still, in seconds: onto it, off it and between
/// two of them.
pub const FADE_S: f64 = 0.15;

/// The file of the still of `band` (1 at the top to 10 at the bottom) at `scale` inside the pack
/// folder `dir`: `point/point_<01..10>@<1x|2x>.png`.
pub fn still_path(dir: &Path, band: u8, scale: Scale) -> PathBuf {
    still::still_path(dir, StillSet::Point, band, scale)
}

/// The band of the chart `chart` that `pos` is in: which tenth of its height, 1 at the top to 10 at
/// the bottom. `None` off the chart, without a position, or without a chart of any size.
pub fn band_of(chart: Option<Rect>, pos: Option<Pos2>) -> Option<u8> {
    still::band_of(chart, pos, BANDS)
}

/// Where a right click was released this frame: the secondary button went up as a click, not at the
/// end of a drag. The second click of a double click is a click too.
pub fn right_click(input: &InputState) -> Option<Pos2> {
    if input.pointer.button_clicked(PointerButton::Secondary) {
        input.pointer.interact_pos()
    } else {
        None
    }
}

/// The band a right click at `click` points at: the click must be on the chart `area`, and the
/// chart's layer must be the top one there (`layer_at`), so a window or a menu above the chart
/// takes the click.
pub fn clicked_band(
    area: Option<ChartArea>,
    click: Option<Pos2>,
    layer_at: impl Fn(Pos2) -> Option<LayerId>,
) -> Option<u8> {
    let area = area?;
    let click = click.filter(|p| layer_at(*p) == Some(area.layer))?;
    band_of(Some(area.rect), Some(click))
}

/// The band she points at and when she stops.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Pointing {
    band: u8,
    /// `None` while she points until she is told to stop
    until: Option<f64>,
}

/// What the hand does.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Hand {
    pointing: Option<Pointing>,
}

impl Hand {
    /// One frame at `now`. `click` is the band of a right click on the chart this frame and `free`
    /// whether a still may stand in for the face. A click while free points at its band for
    /// [`HOLD_S`] from now, whether she pointed before or not and at whichever band; the pointing
    /// ends when that time is up, or at once when the face is not free. A hand the program holds
    /// stays as it is whatever the face does and wherever is clicked. Returns the band she points
    /// at.
    pub fn step(&mut self, click: Option<u8>, free: bool, now: f64) -> Option<u8> {
        if self.is_held() {
            return self.band();
        }
        if !free {
            self.pointing = None;
            return None;
        }
        if let Some(band) = click {
            self.pointing = Some(Pointing {
                band,
                until: Some(now + HOLD_S),
            });
        }
        if self.pointing.and_then(|p| p.until).is_some_and(|until| now >= until) {
            self.pointing = None;
        }
        self.band()
    }

    /// Points at `band` until [`Hand::release`], whatever she did before.
    pub fn hold(&mut self, band: u8) {
        self.pointing = Some(Pointing { band, until: None });
    }

    /// Takes down a hand the program holds; the pointing of a click goes on.
    pub fn release(&mut self) {
        if self.is_held() {
            self.pointing = None;
        }
    }

    /// Whether the program holds the hand up.
    pub fn is_held(&self) -> bool {
        self.pointing.is_some_and(|p| p.until.is_none())
    }

    /// The band she points at, as of the last frame.
    pub fn band(&self) -> Option<u8> {
        self.pointing.map(|p| p.band)
    }

    /// Seconds from `now` until she stops pointing by herself; `None` while she does not point, or
    /// points until she is told to stop.
    pub fn left_s(&self, now: f64) -> Option<f64> {
        self.pointing.and_then(|p| p.until).map(|until| (until - now).max(0.0))
    }
}

#[cfg(test)]
mod tests {
    use egui::{Event, Modifiers, RawInput, Vec2};

    use super::*;

    fn chart() -> Rect {
        Rect::from_min_max(Pos2::new(100.0, 50.0), Pos2::new(300.0, 550.0))
    }

    #[test]
    fn the_band_is_the_tenth_of_the_chart_the_click_is_in() {
        let at = |y: f32| band_of(Some(chart()), Some(Pos2::new(200.0, y)));
        assert_eq!(at(50.0), Some(1), "the top edge");
        assert_eq!(at(99.9), Some(1));
        assert_eq!(at(100.0), Some(2));
        assert_eq!(at(275.0), Some(5));
        assert_eq!(at(300.0), Some(6), "the middle is the top of the lower half");
        assert_eq!(at(499.9), Some(9));
        assert_eq!(at(500.0), Some(10));
        assert_eq!(at(550.0), Some(10), "the bottom edge");
        // Each band once, top to bottom, from the middles of the bands.
        let middles: Vec<Option<u8>> = (0..10).map(|k| at(75.0 + 50.0 * k as f32)).collect();
        assert_eq!(middles, (1..=10).map(Some).collect::<Vec<_>>());
        // The left and right edges count; off the chart, without a position or a chart, no band.
        assert_eq!(band_of(Some(chart()), Some(Pos2::new(100.0, 60.0))), Some(1));
        assert_eq!(band_of(Some(chart()), Some(Pos2::new(300.0, 540.0))), Some(10));
        assert_eq!(band_of(Some(chart()), Some(Pos2::new(99.0, 300.0))), None);
        assert_eq!(at(49.0), None);
        assert_eq!(at(551.0), None);
        assert_eq!(band_of(Some(chart()), None), None);
        assert_eq!(band_of(None, Some(Pos2::new(200.0, 300.0))), None);
        let flat = Rect::from_min_max(Pos2::new(0.0, 10.0), Pos2::new(100.0, 10.0));
        assert_eq!(band_of(Some(flat), Some(Pos2::new(50.0, 10.0))), None);
        assert_eq!(
            still_path(Path::new("pack"), 1, Scale::X1),
            Path::new("pack").join("point").join("point_01@1x.png")
        );
    }

    #[test]
    fn a_click_counts_on_the_chart_with_nothing_above_it() {
        let chart_layer = LayerId::background();
        let menu = LayerId::new(egui::Order::Foreground, egui::Id::new("menu"));
        let area = Some(ChartArea {
            rect: chart(),
            layer: chart_layer,
        });
        let open = |_: Pos2| Some(chart_layer);
        assert_eq!(clicked_band(area, Some(Pos2::new(150.0, 60.0)), open), Some(1));
        assert_eq!(clicked_band(area, Some(Pos2::new(150.0, 520.0)), open), Some(10));
        assert_eq!(
            clicked_band(area, Some(Pos2::new(150.0, 560.0)), open),
            None,
            "below it"
        );
        assert_eq!(
            clicked_band(area, Some(Pos2::new(50.0, 300.0)), open),
            None,
            "left of it"
        );
        assert_eq!(clicked_band(area, None, open), None, "no click");
        assert_eq!(clicked_band(None, Some(Pos2::new(150.0, 60.0)), open), None, "no chart");
        // A menu above the lower half of the chart takes the clicks there.
        let covered = |p: Pos2| Some(if p.y > 300.0 { menu } else { chart_layer });
        assert_eq!(clicked_band(area, Some(Pos2::new(150.0, 320.0)), covered), None);
        assert_eq!(clicked_band(area, Some(Pos2::new(150.0, 280.0)), covered), Some(5));
        assert_eq!(clicked_band(area, Some(Pos2::new(150.0, 280.0)), |_| None), None);
    }

    /// What [`right_click`] finds in a frame of `events` at `time`, after the frames before it.
    fn clicks(frames: &[(f64, Vec<Event>)]) -> Vec<Option<Pos2>> {
        let ctx = egui::Context::default();
        frames
            .iter()
            .map(|(time, events)| {
                let mut found = None;
                let _ = ctx.run(
                    RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 700.0))),
                        time: Some(*time),
                        events: events.clone(),
                        ..Default::default()
                    },
                    |ctx| found = ctx.input(right_click),
                );
                found
            })
            .collect()
    }

    fn button(button: PointerButton, pressed: bool, pos: Pos2) -> Event {
        Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: Modifiers::NONE,
        }
    }

    #[test]
    fn a_right_click_is_found_where_it_is_released_and_a_left_click_or_a_drag_is_not() {
        let at = Pos2::new(250.0, 120.0);
        let right = |pressed| button(PointerButton::Secondary, pressed, at);
        let left = |pressed| button(PointerButton::Primary, pressed, at);
        // Pressed in one frame, released in the next: found in the second one only.
        assert_eq!(
            clicks(&[(1.0, vec![right(true)]), (1.05, vec![right(false)]), (1.1, vec![])]),
            vec![None, Some(at), None]
        );
        // A double click is two clicks.
        assert_eq!(
            clicks(&[
                (1.0, vec![right(true)]),
                (1.05, vec![right(false)]),
                (1.1, vec![right(true)]),
                (1.15, vec![right(false)]),
            ]),
            vec![None, Some(at), None, Some(at)]
        );
        // The left button is not a right click.
        assert_eq!(
            clicks(&[(1.0, vec![left(true)]), (1.05, vec![left(false)])]),
            vec![None, None]
        );
        // A right drag across the chart is not a click.
        let far = Pos2::new(250.0, 400.0);
        assert_eq!(
            clicks(&[
                (1.0, vec![right(true)]),
                (1.05, vec![Event::PointerMoved(far)]),
                (1.1, vec![button(PointerButton::Secondary, false, far)]),
            ]),
            vec![None, None, None]
        );
    }

    #[test]
    fn a_click_points_at_its_band_for_five_seconds() {
        let mut hand = Hand::default();
        assert_eq!(hand.step(None, true, 0.0), None);
        assert_eq!(hand.left_s(0.0), None);
        assert_eq!(hand.step(Some(3), true, 1.0), Some(3));
        assert_eq!(hand.left_s(1.0), Some(HOLD_S));
        assert_eq!(hand.step(None, true, 3.0), Some(3), "held");
        assert!((hand.left_s(3.0).unwrap() - 3.0).abs() < 1e-9);
        assert_eq!(hand.step(None, true, 1.0 + HOLD_S - 0.001), Some(3));
        assert_eq!(hand.step(None, true, 1.0 + HOLD_S), None, "the time is up");
        assert_eq!(hand.band(), None);
        assert_eq!(hand.left_s(7.0), None);
        // A late frame ends it as well.
        hand.step(Some(1), true, 10.0);
        assert_eq!(hand.step(None, true, 30.0), None);
    }

    #[test]
    fn another_click_points_again_and_starts_the_time_over() {
        let mut hand = Hand::default();
        hand.step(Some(2), true, 0.0);
        assert_eq!(hand.step(Some(8), true, 4.0), Some(8), "another band");
        assert_eq!(hand.step(None, true, 5.5), Some(8), "past the first click's time");
        assert_eq!(hand.step(Some(8), true, 8.5), Some(8), "the same band again");
        assert_eq!(hand.step(None, true, 13.0), Some(8));
        assert_eq!(hand.left_s(13.0), Some(0.5));
        assert_eq!(hand.step(None, true, 13.5), None);
    }

    #[test]
    fn a_hand_the_program_holds_stays_up_until_it_is_released() {
        let mut hand = Hand::default();
        hand.hold(4);
        assert!(hand.is_held());
        assert_eq!(hand.step(None, true, 10.0), Some(4));
        assert_eq!(hand.left_s(10.0), None, "no time is set for its end");
        assert_eq!(hand.step(None, false, 600.0), Some(4), "a busy face leaves it up");
        assert_eq!(hand.step(Some(7), true, 601.0), Some(4), "a click does not move it");
        hand.hold(5);
        assert_eq!(hand.step(None, true, 602.0), Some(5), "another band");
        hand.release();
        assert_eq!(hand.step(None, true, 603.0), None);
        // The pointing of a click has its own time: releasing leaves it alone.
        hand.step(Some(2), true, 604.0);
        hand.release();
        assert!(!hand.is_held());
        assert_eq!(hand.step(None, true, 605.0), Some(2));
        assert_eq!(hand.step(None, true, 604.0 + HOLD_S), None);
    }

    #[test]
    fn a_busy_face_ends_the_pointing_and_a_click_meanwhile_is_dropped() {
        let mut hand = Hand::default();
        hand.step(Some(6), true, 0.0);
        // An event, a round, a chat: not free, so it ends at once and does not come back.
        assert_eq!(hand.step(None, false, 1.0), None);
        assert_eq!(hand.left_s(1.0), None);
        assert_eq!(hand.step(None, true, 1.5), None, "not resumed");
        // A click while busy is not kept for later.
        assert_eq!(hand.step(Some(4), false, 2.0), None);
        assert_eq!(hand.step(None, true, 2.1), None);
        assert_eq!(hand.step(Some(4), true, 2.2), Some(4));
    }
}
