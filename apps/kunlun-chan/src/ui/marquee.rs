//! The ticker's motion: an offset that grows at a steady speed while the text does not fit and
//! nothing holds it, and comes round again after one cycle of the text. The caller asks for a
//! frame every [`FRAME`] while it moves.

use std::time::Duration;

/// How fast the text scrolls, in points a second.
pub const SPEED: f32 = 30.0;
/// The time between two frames while it scrolls.
pub const FRAME: Duration = Duration::from_millis(33);
/// The longest step one frame moves the text, in seconds, so a window that drew no frame for a
/// while does not jump.
const MAX_STEP_S: f64 = 0.1;

/// Where the text stands.
#[derive(Debug, Clone, Default)]
pub struct Scroller {
    offset: f32,
    last_s: Option<f64>,
}

impl Scroller {
    /// The offset at `time_s` (seconds of the window's clock) for a text that repeats every
    /// `cycle` points (`None`: it fits and stands at the start); `hold` keeps it where it is.
    pub fn advance(&mut self, time_s: f64, hold: bool, cycle: Option<f32>) -> f32 {
        let step = self.last_s.map_or(0.0, |l| (time_s - l).clamp(0.0, MAX_STEP_S));
        self.last_s = Some(time_s);
        match cycle {
            Some(c) if c > 0.0 => {
                if !hold {
                    self.offset += step as f32 * SPEED;
                }
                self.offset = self.offset.rem_euclid(c);
            }
            _ => self.offset = 0.0,
        }
        self.offset
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_text_moves_at_thirty_points_a_second_and_comes_round() {
        let mut s = Scroller::default();
        assert_eq!(
            s.advance(10.0, false, Some(100.0)),
            0.0,
            "the first frame only learns the time"
        );
        assert!((s.advance(10.05, false, Some(100.0)) - 1.5).abs() < 1e-4);
        // A held text stands still; a long gap between frames moves it one short step only.
        assert!((s.advance(10.5, true, Some(100.0)) - 1.5).abs() < 1e-4);
        assert!((s.advance(20.0, false, Some(100.0)) - 4.5).abs() < 1e-4);
        // Past a cycle it starts over.
        for k in 1..=40 {
            s.advance(20.0 + f64::from(k) * 0.1, false, Some(100.0));
        }
        let at = s.advance(24.1, false, Some(100.0));
        assert!((at - ((4.5 + 41.0 * 3.0) % 100.0)).abs() < 1e-2, "{at}");
        // A text that fits stands at the start.
        assert_eq!(s.advance(25.0, false, None), 0.0);
    }
}
