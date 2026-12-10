//! What the character's face shows: a base from her state, an override while she talks or thinks,
//! and one-shot clips for events. Pure: the clock is an argument.

use std::collections::{BTreeMap, VecDeque};

use super::manifest::{ClipId, EmotionCfg};

/// The most events that wait for their turn.
const QUEUE_MAX: usize = 2;
/// The same clip asked for again within this many seconds is dropped.
const DEDUP_S: f64 = 3.0;
/// An event waits at most this many seconds while she is talking.
const WAIT_S: f64 = 10.0;

/// What the face is chosen from.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EmotionInputs {
    /// Calm, 0 to 100
    pub calm: f32,
    /// Some holding is in trouble
    pub tense: bool,
    /// A chat reply is streaming, or she is explaining what she did to the player's order
    pub chatting: bool,
    /// A decision round is running (before the open and after the close included)
    pub deciding: bool,
}

/// Why she is surprised.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SurpriseCause {
    Gap,
    VolumeBreakout,
    PositionSold,
    Rejected,
}

/// Something that happened and shows on her face for a moment.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum EmotionEvent {
    /// A trade she decided closed in profit: `r` R gained, `streak` wins in a row with it
    ProfitExit {
        r: f32,
        streak: u32,
    },
    /// A lot of hers closed at a loss
    StopOut,
    Surprised(SurpriseCause),
}

impl EmotionEvent {
    /// The one-shot clip of the event.
    pub fn clip(self) -> ClipId {
        match self {
            EmotionEvent::ProfitExit { r, streak } if r >= 2.0 || streak >= 3 => ClipId::Excited,
            EmotionEvent::ProfitExit { .. } => ClipId::Happy,
            EmotionEvent::StopOut => ClipId::Sad,
            EmotionEvent::Surprised(_) => ClipId::Surprised,
        }
    }
}

/// Which of several waiting events plays first: lower goes first.
fn rank(clip: ClipId) -> u8 {
    match clip {
        ClipId::Surprised => 0,
        ClipId::Excited => 1,
        ClipId::Happy => 2,
        _ => 3,
    }
}

/// What to show now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pick {
    /// The loop clip that holds the state
    pub loop_clip: ClipId,
    /// A one-shot clip to play now, then return to the loop clip
    pub once_clip: Option<ClipId>,
}

/// The queue of event clips.
#[derive(Debug, Default)]
pub struct Emotion {
    /// Waiting clips with the time they were asked for
    queue: VecDeque<(ClipId, f64)>,
    /// When each clip was last asked for
    last_event: BTreeMap<ClipId, f64>,
}

impl Emotion {
    /// The loop clip that shows the state when nothing happens: frustrated when calm is low, else
    /// tense when a holding is in trouble, else calm.
    pub fn base(inputs: &EmotionInputs, cfg: &EmotionCfg) -> ClipId {
        if inputs.calm < cfg.frustrated_below {
            ClipId::Frustrated
        } else if inputs.tense {
            ClipId::IdleTense
        } else {
            ClipId::IdleCalm
        }
    }

    /// The loop clip: talking beats thinking beats the base.
    pub fn loop_clip(inputs: &EmotionInputs, cfg: &EmotionCfg) -> ClipId {
        if inputs.chatting {
            ClipId::Talking
        } else if inputs.deciding {
            ClipId::Thinking
        } else {
            Self::base(inputs, cfg)
        }
    }

    /// Takes an event at `now` (seconds). The same clip within three seconds of the last time is
    /// dropped; at most two events wait, and a full queue keeps the ones that rank first.
    pub fn push_event(&mut self, e: EmotionEvent, now: f64) {
        let clip = e.clip();
        if self.last_event.get(&clip).is_some_and(|t| now - t < DEDUP_S) {
            return;
        }
        self.last_event.insert(clip, now);
        if self.queue.len() >= QUEUE_MAX {
            let Some((worst, (worst_clip, _))) = self.queue.iter().enumerate().max_by_key(|(_, (c, _))| rank(*c))
            else {
                return;
            };
            if rank(clip) >= rank(*worst_clip) {
                return;
            }
            self.queue.remove(worst);
        }
        self.queue.push_back((clip, now));
    }

    /// What to show at `now` (seconds). While she talks, events wait and are dropped after ten
    /// seconds; otherwise the one that ranks first plays (surprised, excited, happy, sad), the
    /// older first among equals.
    pub fn pick(&mut self, inputs: &EmotionInputs, now: f64, cfg: &EmotionCfg) -> Pick {
        let loop_clip = Self::loop_clip(inputs, cfg);
        if loop_clip == ClipId::Talking {
            self.queue.retain(|(_, at)| now - at <= WAIT_S);
            return Pick {
                loop_clip,
                once_clip: None,
            };
        }
        let first = self
            .queue
            .iter()
            .enumerate()
            .min_by_key(|(i, (c, _))| (rank(*c), *i))
            .map(|(i, _)| i);
        let once_clip = first.and_then(|i| self.queue.remove(i)).map(|(c, _)| c);
        Pick { loop_clip, once_clip }
    }

    /// Number of events waiting.
    pub fn waiting(&self) -> usize {
        self.queue.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ClipId::*;

    fn inputs(calm: f32, tense: bool, chatting: bool, deciding: bool) -> EmotionInputs {
        EmotionInputs {
            calm,
            tense,
            chatting,
            deciding,
        }
    }

    #[test]
    fn emotion_base_golden() {
        let cfg = EmotionCfg::default();
        for (calm, tense, expected) in [
            (60.0, false, IdleCalm),
            (60.0, true, IdleTense),
            (30.0, false, IdleCalm),
            (30.0, true, IdleTense),
            (29.9, false, Frustrated),
            (29.9, true, Frustrated),
            (0.0, false, Frustrated),
            (100.0, true, IdleTense),
        ] {
            assert_eq!(
                Emotion::base(&inputs(calm, tense, false, false), &cfg),
                expected,
                "{calm} {tense}"
            );
        }
        let strict = EmotionCfg {
            frustrated_below: 50.0,
            ..cfg
        };
        assert_eq!(Emotion::base(&inputs(45.0, false, false, false), &strict), Frustrated);
    }

    #[test]
    fn emotion_overrides_golden() {
        let cfg = EmotionCfg::default();
        for (calm, tense, chatting, deciding, expected) in [
            (60.0, false, false, false, IdleCalm),
            (60.0, false, false, true, Thinking),
            (60.0, false, true, false, Talking),
            (60.0, false, true, true, Talking),
            (10.0, true, false, true, Thinking),
            (10.0, true, true, false, Talking),
            (10.0, true, false, false, Frustrated),
        ] {
            assert_eq!(
                Emotion::loop_clip(&inputs(calm, tense, chatting, deciding), &cfg),
                expected,
                "{calm} {tense} {chatting} {deciding}"
            );
        }
    }

    #[test]
    fn emotion_events_golden() {
        let cfg = EmotionCfg::default();
        let calm = inputs(60.0, false, false, false);
        let talking = inputs(60.0, false, true, false);
        let play = |e: EmotionEvent| {
            let mut em = Emotion::default();
            em.push_event(e, 0.0);
            em.pick(&calm, 0.0, &cfg).once_clip
        };
        // Profit: 2 R or three wins in a row is excited, any other profit happy.
        assert_eq!(play(EmotionEvent::ProfitExit { r: 2.0, streak: 1 }), Some(Excited));
        assert_eq!(play(EmotionEvent::ProfitExit { r: 0.5, streak: 3 }), Some(Excited));
        assert_eq!(play(EmotionEvent::ProfitExit { r: 1.9, streak: 2 }), Some(Happy));
        assert_eq!(play(EmotionEvent::StopOut), Some(Sad));
        for cause in [
            SurpriseCause::Gap,
            SurpriseCause::VolumeBreakout,
            SurpriseCause::PositionSold,
            SurpriseCause::Rejected,
        ] {
            assert_eq!(play(EmotionEvent::Surprised(cause)), Some(Surprised));
        }
        // The event plays once, over the loop clip of the moment.
        let mut em = Emotion::default();
        em.push_event(EmotionEvent::StopOut, 0.0);
        let pick = em.pick(&inputs(60.0, true, false, true), 0.0, &cfg);
        assert_eq!(
            pick,
            Pick {
                loop_clip: Thinking,
                once_clip: Some(Sad)
            }
        );
        assert_eq!(em.pick(&calm, 0.1, &cfg).once_clip, None);

        // Several at once: surprised, excited, happy, sad.
        let mut em = Emotion::default();
        em.push_event(EmotionEvent::StopOut, 0.0);
        em.push_event(EmotionEvent::Surprised(SurpriseCause::Gap), 0.0);
        assert_eq!(em.pick(&calm, 0.0, &cfg).once_clip, Some(Surprised));
        assert_eq!(em.pick(&calm, 0.0, &cfg).once_clip, Some(Sad));
        // The queue holds two: a third that ranks lower is dropped, one that ranks higher
        // replaces the lowest.
        let mut em = Emotion::default();
        em.push_event(EmotionEvent::StopOut, 0.0);
        em.push_event(EmotionEvent::ProfitExit { r: 0.1, streak: 1 }, 0.0);
        em.push_event(EmotionEvent::Surprised(SurpriseCause::Gap), 0.0);
        assert_eq!(em.waiting(), 2);
        assert_eq!(em.pick(&calm, 0.0, &cfg).once_clip, Some(Surprised));
        assert_eq!(em.pick(&calm, 0.0, &cfg).once_clip, Some(Happy));
        assert_eq!(em.pick(&calm, 0.0, &cfg).once_clip, None);
        let mut em = Emotion::default();
        em.push_event(EmotionEvent::Surprised(SurpriseCause::Gap), 0.0);
        em.push_event(EmotionEvent::ProfitExit { r: 0.1, streak: 1 }, 0.0);
        em.push_event(EmotionEvent::StopOut, 0.0);
        assert_eq!(em.waiting(), 2);
        assert_eq!(em.pick(&calm, 0.0, &cfg).once_clip, Some(Surprised));
        assert_eq!(em.pick(&calm, 0.0, &cfg).once_clip, Some(Happy));

        // The same clip within 3 s is one event.
        let mut em = Emotion::default();
        em.push_event(EmotionEvent::StopOut, 0.0);
        em.push_event(EmotionEvent::StopOut, 2.9);
        assert_eq!(em.waiting(), 1);
        assert!(em.pick(&calm, 3.0, &cfg).once_clip.is_some());
        em.push_event(EmotionEvent::StopOut, 3.1);
        assert_eq!(em.waiting(), 1, "3.1 s after the last accepted one");
        assert_eq!(em.pick(&calm, 3.1, &cfg).once_clip, Some(Sad));

        // While she talks the event waits, up to 10 s, then it is dropped.
        let mut em = Emotion::default();
        em.push_event(EmotionEvent::StopOut, 0.0);
        assert_eq!(
            em.pick(&talking, 5.0, &cfg),
            Pick {
                loop_clip: Talking,
                once_clip: None
            }
        );
        assert_eq!(em.waiting(), 1);
        assert_eq!(
            em.pick(&calm, 6.0, &cfg).once_clip,
            Some(Sad),
            "she stopped talking in time"
        );
        em.push_event(EmotionEvent::ProfitExit { r: 3.0, streak: 1 }, 20.0);
        assert_eq!(em.pick(&talking, 30.0, &cfg).once_clip, None);
        assert_eq!(em.waiting(), 1, "10 s exactly is still waiting");
        assert_eq!(em.pick(&talking, 30.1, &cfg).once_clip, None);
        assert_eq!(em.waiting(), 0, "dropped");
        assert_eq!(em.pick(&calm, 31.0, &cfg).once_clip, None);
    }
}
