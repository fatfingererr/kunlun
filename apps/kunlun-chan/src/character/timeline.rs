//! When each frame of a clip is shown. The frames carry their own delays (an encoder merges
//! neighbouring equal frames and adds their delays), so a clip has no fixed frame rate.

/// The delay a frame without one gets, in milliseconds.
const DEFAULT_DELAY_MS: u32 = 83;
/// The timer jitter a frame boundary tolerates unless the pack says otherwise, in milliseconds.
pub const DEFAULT_TOLERANCE_MS: u32 = 4;

/// The frame delays of one clip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Timeline {
    delays_ms: Vec<u32>,
    total_ms: u64,
    once: bool,
    tolerance_ms: u32,
}

/// What a clip shows at one moment.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct At {
    /// Index of the frame to show
    pub frame: usize,
    /// A clip that plays once has played through
    pub ended: bool,
    /// Seconds until the frame changes; 0 for a clip that has ended
    pub next_in_s: f64,
}

impl Timeline {
    /// The timeline of frames with `delays_ms`; a delay of 0 is taken as 83 ms and a clip without
    /// frames as one frame.
    pub fn new(delays_ms: Vec<u32>, once: bool) -> Self {
        Self::with_tolerance(delays_ms, once, DEFAULT_TOLERANCE_MS)
    }

    /// As [`Timeline::new`], with a jitter tolerance of `tolerance_ms`.
    pub fn with_tolerance(mut delays_ms: Vec<u32>, once: bool, tolerance_ms: u32) -> Self {
        if delays_ms.is_empty() {
            delays_ms.push(DEFAULT_DELAY_MS);
        }
        for d in &mut delays_ms {
            if *d == 0 {
                *d = DEFAULT_DELAY_MS;
            }
        }
        let total_ms = delays_ms.iter().map(|d| u64::from(*d)).sum::<u64>().max(1);
        Timeline {
            delays_ms,
            total_ms,
            once,
            tolerance_ms,
        }
    }

    /// Number of frames.
    pub fn frames(&self) -> usize {
        self.delays_ms.len()
    }

    /// Whether the clip plays once.
    pub fn is_once(&self) -> bool {
        self.once
    }

    /// Length of one round, in milliseconds.
    pub fn total_ms(&self) -> u64 {
        self.total_ms
    }

    /// The frame to show `elapsed_s` after the clip started. A clip that plays once holds its last
    /// frame and reports `ended`; a loop starts again. A frame boundary counts as reached a
    /// little early, by the tolerance.
    pub fn at(&self, elapsed_s: f64) -> At {
        let ms = (elapsed_s * 1000.0 + f64::from(self.tolerance_ms)).max(0.0) as u64;
        let last = self.delays_ms.len() - 1;
        if self.once && ms >= self.total_ms {
            return At {
                frame: last,
                ended: true,
                next_in_s: 0.0,
            };
        }
        let mut t = ms % self.total_ms;
        for (i, d) in self.delays_ms.iter().enumerate() {
            let d = u64::from(*d);
            if t < d {
                return At {
                    frame: i,
                    ended: false,
                    next_in_s: (d - t) as f64 / 1000.0,
                };
            }
            t -= d;
        }
        At {
            frame: last,
            ended: false,
            next_in_s: 0.0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frames(t: &Timeline, times: &[f64]) -> Vec<usize> {
        times.iter().map(|s| t.at(*s).frame).collect()
    }

    #[test]
    fn timeline_uses_each_frames_own_delay() {
        let t = Timeline::new(vec![80, 160, 80], false);
        // Frames end at 80, 240 and 320 ms; the loop starts again at 320 ms.
        assert_eq!(
            frames(&t, &[0.0, 0.05, 0.09, 0.23, 0.24, 0.30, 0.33, 0.45, 0.65]),
            [0, 0, 1, 1, 2, 2, 0, 1, 0]
        );
        assert!(!t.at(5.0).ended);
        let a = t.at(0.0);
        assert!((a.next_in_s - 0.076).abs() < 1e-9, "{}", a.next_in_s);
        assert_eq!(t.total_ms(), 320);
        assert_eq!(t.frames(), 3);
    }

    #[test]
    fn timeline_one_shot_holds_the_last_frame_and_reports_the_end() {
        let t = Timeline::new(vec![80, 160, 80], true);
        assert_eq!((t.at(0.2).frame, t.at(0.2).ended), (1, false));
        let end = t.at(0.32);
        assert_eq!((end.frame, end.ended), (2, true));
        let late = t.at(30.0);
        assert_eq!((late.frame, late.ended, late.next_in_s), (2, true, 0.0));
        assert!(t.is_once());
    }

    #[test]
    fn timeline_tolerates_four_milliseconds_of_jitter() {
        let t = Timeline::new(vec![80, 160, 80], false);
        assert_eq!(t.at(0.0751).frame, 0, "75 ms is still the first frame");
        assert_eq!(t.at(0.0761).frame, 1, "76 ms counts as 80 ms");
        assert_eq!(t.at(0.079).frame, 1, "79 ms is the next frame");
        // No tolerance: a boundary is a boundary.
        let strict = Timeline::with_tolerance(vec![80, 160, 80], false, 0);
        assert_eq!(strict.at(0.079).frame, 0);
        assert_eq!(strict.at(0.081).frame, 1);
    }

    #[test]
    fn a_zero_delay_and_an_empty_clip_have_a_frame_time() {
        let t = Timeline::new(vec![0, 0], false);
        assert_eq!(t.total_ms(), 166);
        let empty = Timeline::new(vec![], true);
        assert_eq!(empty.frames(), 1);
        assert_eq!(empty.at(0.0).frame, 0);
        assert!(empty.at(1.0).ended);
        assert_eq!(Timeline::new(vec![80], false).at(-1.0).frame, 0);
    }
}
