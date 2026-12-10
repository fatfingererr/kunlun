//! Which clip plays and what to draw at one moment. Pure: the clock is an argument and nothing
//! here touches egui.
//!
//! Two rules keep the picture right when one clip gives way to another and when frames are
//! scheduled:
//!
//! 1. While a clip fades in, the old one stays opaque underneath, so the background never shows
//!    through a half-transparent pair ([`DrawPlan::layers`] is bottom to top).
//! 2. The wake-up for the next frame must add the frame time egui subtracts from every delay it is
//!    given ([`repaint_delay`]).

use std::collections::BTreeSet;
use std::time::Duration;

use super::manifest::ClipId;
use super::timeline::Timeline;

/// The longest the window may sleep without redrawing, in seconds, so that timers other than the
/// frames (events waiting, the parameters' bars) are looked at.
pub const MAX_SLEEP_S: f64 = 1.0;

/// A clip, the moment it started.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Playing {
    clip: ClipId,
    start: f64,
}

/// A clip on its way out.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Fading {
    playing: Playing,
    since: f64,
}

/// One picture to draw.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Layer {
    pub clip: ClipId,
    pub frame: usize,
    /// 0 to 1
    pub alpha: f32,
}

/// What to draw now and when to look again.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DrawPlan {
    /// The pictures from the bottom up
    pub layers: Vec<Layer>,
    /// Seconds until a frame changes; `None` when nothing is on screen
    pub next_in_s: Option<f64>,
    /// A fade is running: draw again at once
    pub fading: bool,
}

/// How long to ask egui to sleep before the next frame: `None` while a fade runs (draw
/// continuously), else the time to the next frame plus the `predicted_dt` egui takes off every
/// delay, at most [`MAX_SLEEP_S`].
pub fn repaint_delay(plan: &DrawPlan, predicted_dt: f32) -> Option<Duration> {
    if plan.fading {
        return None;
    }
    let next = plan.next_in_s.unwrap_or(MAX_SLEEP_S).clamp(0.0, MAX_SLEEP_S);
    Some(Duration::from_secs_f64(next + f64::from(predicted_dt.max(0.0))))
}

/// The clip on screen, the one fading out, and the one to return to.
#[derive(Debug, Clone)]
pub struct Player {
    current: Option<Playing>,
    previous: Option<Fading>,
    base: ClipId,
    fade_s: f64,
    once: BTreeSet<ClipId>,
}

impl Player {
    /// A player that fades for `fade_s` seconds; `once` are the clips that play one time.
    pub fn new(base: ClipId, fade_s: f64, once: BTreeSet<ClipId>) -> Self {
        Player {
            current: None,
            previous: None,
            base,
            fade_s: fade_s.max(0.0),
            once,
        }
    }

    /// The clip playing now.
    pub fn current(&self) -> Option<ClipId> {
        self.current.map(|p| p.clip)
    }

    /// The clips that are on screen: the one playing and the one fading out.
    pub fn on_screen(&self) -> Vec<ClipId> {
        self.current
            .iter()
            .map(|p| p.clip)
            .chain(self.previous.iter().map(|f| f.playing.clip))
            .collect()
    }

    /// Whether a clip is fading out under the one playing.
    pub fn is_fading(&self) -> bool {
        self.previous.is_some()
    }

    /// Starts the clip that plays again from its first frame, without a fade.
    pub fn restart(&mut self, now: f64) {
        if let Some(cur) = self.current.as_mut() {
            cur.start = now;
        }
    }

    /// The loop clip that the state asks for when nothing happens. If a loop clip is playing it
    /// gives way to it at once; a clip that plays once finishes first and then fades into it.
    pub fn set_base(&mut self, clip: ClipId, now: f64) {
        self.base = clip;
        if self
            .current
            .is_some_and(|p| !self.once.contains(&p.clip) && p.clip != clip)
        {
            self.play(clip, now);
        }
    }

    /// Switches to `clip`. The same loop clip again does nothing; a clip that plays once starts
    /// over.
    pub fn play(&mut self, clip: ClipId, now: f64) {
        if let Some(cur) = self.current {
            if cur.clip == clip && !self.once.contains(&clip) {
                return;
            }
            // What was fading in becomes the opaque old picture; what it faded over is gone.
            self.previous = Some(Fading {
                playing: cur,
                since: now,
            });
        }
        self.current = Some(Playing { clip, start: now });
    }

    /// Advances to `now`: a clip that played once fades back to the base clip. Returns what to
    /// draw; `timelines` gives a resident clip's timeline.
    pub fn frame<'a>(&mut self, now: f64, timelines: &dyn Fn(ClipId) -> Option<&'a Timeline>) -> DrawPlan {
        if let Some(cur) = self.current {
            let ended = timelines(cur.clip).is_some_and(|t| t.at(now - cur.start).ended);
            if ended {
                self.play(self.base, now);
            }
        }
        let mut plan = DrawPlan::default();
        let mut alpha = 1.0f32;
        if let Some(prev) = self.previous {
            let t = if self.fade_s > 0.0 {
                ((now - prev.since) / self.fade_s) as f32
            } else {
                1.0
            };
            if t >= 1.0 {
                self.previous = None;
            } else {
                alpha = t.clamp(0.0, 1.0);
                plan.fading = true;
                self.push(&mut plan, prev.playing, now, 1.0, timelines);
            }
        }
        if let Some(cur) = self.current {
            self.push(&mut plan, cur, now, alpha, timelines);
        }
        plan
    }

    fn push<'a>(
        &self,
        plan: &mut DrawPlan,
        playing: Playing,
        now: f64,
        alpha: f32,
        timelines: &dyn Fn(ClipId) -> Option<&'a Timeline>,
    ) {
        let Some(timeline) = timelines(playing.clip) else {
            return;
        };
        let at = timeline.at(now - playing.start);
        plan.layers.push(Layer {
            clip: playing.clip,
            frame: at.frame,
            alpha,
        });
        plan.next_in_s = Some(plan.next_in_s.map_or(at.next_in_s, |n| n.min(at.next_in_s)));
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use ClipId::*;

    struct Clips(BTreeMap<ClipId, Timeline>);

    impl Clips {
        /// Every clip is three frames of 80, 160 and 80 ms; the one-shot ones play once.
        fn new() -> Self {
            Clips(
                ClipId::ALL
                    .into_iter()
                    .map(|c| {
                        (
                            c,
                            Timeline::new(
                                vec![80, 160, 80],
                                c.default_kind() == super::super::manifest::ClipKind::Once,
                            ),
                        )
                    })
                    .collect(),
            )
        }
        fn get(&self, c: ClipId) -> Option<&Timeline> {
            self.0.get(&c)
        }
    }

    fn player() -> Player {
        Player::new(IdleCalm, 0.2, [Happy, Excited, Sad, Surprised].into_iter().collect())
    }

    #[test]
    fn player_fades_in_the_new_clip_over_an_opaque_old_one() {
        let clips = Clips::new();
        let mut p = player();
        p.play(IdleCalm, 0.0);
        assert_eq!(p.frame(0.5, &|c| clips.get(c)).layers.len(), 1);
        p.play(Talking, 1.0);
        let mid = p.frame(1.1, &|c| clips.get(c));
        assert!(mid.fading);
        assert_eq!(mid.layers.len(), 2);
        assert_eq!((mid.layers[0].clip, mid.layers[0].alpha), (IdleCalm, 1.0));
        assert_eq!(mid.layers[1].clip, Talking);
        assert!((mid.layers[1].alpha - 0.5).abs() < 1e-5);
        // The old clip keeps playing underneath: it is further along than at the switch.
        assert_eq!(mid.layers[0].frame, clips.get(IdleCalm).unwrap().at(1.1).frame);
        let done = p.frame(1.25, &|c| clips.get(c));
        assert!(!done.fading);
        assert_eq!(
            done.layers,
            vec![Layer {
                clip: Talking,
                frame: done.layers[0].frame,
                alpha: 1.0
            }]
        );
        // A switch in the middle of a fade keeps the picture opaque below.
        p.play(Thinking, 2.0);
        p.play(Sad, 2.05);
        let plan = p.frame(2.06, &|c| clips.get(c));
        assert_eq!((plan.layers[0].clip, plan.layers[0].alpha), (Thinking, 1.0));
        assert_eq!(plan.layers[1].clip, Sad);
    }

    #[test]
    fn player_returns_to_the_base_after_a_one_shot_clip() {
        let clips = Clips::new();
        let mut p = player();
        p.set_base(IdleCalm, 0.0);
        p.play(IdleCalm, 0.0);
        p.play(Happy, 1.0);
        assert_eq!(p.current(), Some(Happy));
        // 0.32 s long; still happy just before the end.
        p.frame(1.3, &|c| clips.get(c));
        assert_eq!(p.current(), Some(Happy));
        let plan = p.frame(1.33, &|c| clips.get(c));
        assert_eq!(p.current(), Some(IdleCalm));
        assert!(plan.fading);
        assert_eq!(
            (plan.layers[0].clip, plan.layers[0].alpha),
            (Happy, 1.0),
            "the last frame stays opaque"
        );
        assert_eq!(plan.layers[0].frame, 2);
        let after = p.frame(1.6, &|c| clips.get(c));
        assert!(!after.fading);
        assert_eq!(after.layers.len(), 1);
        // The base changed while it played: it fades into the new one.
        p.play(Sad, 3.0);
        p.set_base(IdleTense, 3.1);
        assert_eq!(p.current(), Some(Sad), "a one-shot clip is not cut short");
        p.frame(3.34, &|c| clips.get(c));
        assert_eq!(p.current(), Some(IdleTense));
    }

    #[test]
    fn player_same_loop_clip_twice_is_a_no_op_and_a_one_shot_restarts() {
        let clips = Clips::new();
        let mut p = player();
        p.play(Talking, 0.0);
        p.play(Talking, 5.0);
        let plan = p.frame(5.0, &|c| clips.get(c));
        assert_eq!(plan.layers.len(), 1, "no fade");
        assert!(!plan.fading);
        // The loop kept its own start: 5 s in is 5000 % 320 = 200 ms: frame 1.
        assert_eq!(plan.layers[0].frame, 1);
        p.play(Happy, 6.0);
        p.frame(6.1, &|c| clips.get(c));
        p.play(Happy, 6.2);
        let again = p.frame(6.2, &|c| clips.get(c));
        assert_eq!(again.layers.last().map(|l| (l.clip, l.frame)), Some((Happy, 0)));
        assert!(again.fading, "the restart fades over the old picture of itself");
    }

    #[test]
    fn a_restart_goes_back_to_the_first_frame_without_a_fade() {
        let clips = Clips::new();
        let mut p = player();
        p.restart(1.0);
        assert_eq!(p.current(), None, "nothing to restart");
        p.play(IdleCalm, 0.0);
        assert!(!p.is_fading());
        // 1.1 s into the 320 ms loop is 140 ms: frame 1.
        assert_eq!(p.frame(1.1, &|c| clips.get(c)).layers[0].frame, 1);
        p.restart(1.1);
        let plan = p.frame(1.1, &|c| clips.get(c));
        assert_eq!(plan.layers.len(), 1);
        assert_eq!(plan.layers[0].frame, 0);
        assert!(!plan.fading);
        p.play(Talking, 2.0);
        assert!(p.is_fading());
        p.frame(2.1, &|c| clips.get(c));
        assert!(p.is_fading());
        p.frame(2.2, &|c| clips.get(c));
        assert!(!p.is_fading(), "the fade is over");
    }

    #[test]
    fn a_clip_that_is_not_resident_draws_nothing_and_does_not_end() {
        let mut p = player();
        p.play(Happy, 0.0);
        let plan = p.frame(10.0, &|_| None);
        assert!(plan.layers.is_empty());
        assert_eq!(plan.next_in_s, None);
        assert_eq!(p.current(), Some(Happy));
        assert_eq!(p.on_screen(), vec![Happy]);
    }

    #[test]
    fn repaint_delay_adds_the_predicted_frame_time() {
        let steady = DrawPlan {
            layers: vec![],
            next_in_s: Some(0.076),
            fading: false,
        };
        let d = repaint_delay(&steady, 0.0167).unwrap();
        assert!((d.as_secs_f64() - 0.0927).abs() < 1e-9, "{d:?}");
        let fading = DrawPlan {
            fading: true,
            ..steady.clone()
        };
        assert_eq!(repaint_delay(&fading, 0.0167), None, "a fade draws continuously");
        // Nothing on screen: look again at the longest sleep; a long frame is cut to it too.
        let idle = DrawPlan::default();
        assert_eq!(repaint_delay(&idle, 0.0).unwrap(), Duration::from_secs(1));
        let long = DrawPlan {
            next_in_s: Some(30.0),
            ..DrawPlan::default()
        };
        assert_eq!(repaint_delay(&long, 0.0).unwrap(), Duration::from_secs(1));
    }
}
