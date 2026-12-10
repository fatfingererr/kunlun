//! The eyes that follow the pointer over the chart.
//!
//! The chart is cut into five bands from top to bottom. While the pointer is over it and the face
//! would be the calm loop, one of five stills stands in for the animation: the calm face looking at
//! the pointer's band. A still is the first frame of `idle_calm` with only the eyes moved.
//!
//! The stills are shown, crossfaded, loaded and checked as one set of [`super::still`]; this
//! module holds what is the eyes' own: the folder, the bands and the lengths of the crossfades.
//! The hand that points at a price set on the chart ([`super::point`]) goes before the eyes.
//!
//! A pack without the five stills at the clips' scale has no gaze; that is not an error.

use std::path::{Path, PathBuf};

use egui::{Pos2, Rect};

use super::loader::Scale;
use super::still::{self, StillSet};

/// Folder of the stills inside the pack's folder.
pub const GAZE_DIR: &str = "gaze";
/// Number of bands, and of stills.
pub const BANDS: u8 = 5;
/// Length of the crossfade to a still of the eyes (from the animation or from another one), in
/// seconds.
pub const FADE_TO_STILL_S: f64 = 0.12;
/// Length of the crossfade from a still of the eyes back to the animation, in seconds.
pub const FADE_TO_ANIMATION_S: f64 = 0.15;

/// The file of the still of `band` (1 at the top to 5 at the bottom) at `scale` inside the pack
/// folder `dir`: `gaze/gaze_<band>@<1x|2x>.png`.
pub fn still_path(dir: &Path, band: u8, scale: Scale) -> PathBuf {
    still::still_path(dir, StillSet::Gaze, band, scale)
}

/// The band of the chart `chart` that `pointer` is in: which fifth of its height, 1 at the top to 5
/// at the bottom. `None` off the chart, without a pointer, or without a chart of any size.
pub fn band_of(chart: Option<Rect>, pointer: Option<Pos2>) -> Option<u8> {
    still::band_of(chart, pointer, BANDS)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chart() -> Rect {
        Rect::from_min_max(Pos2::new(100.0, 50.0), Pos2::new(300.0, 550.0))
    }

    #[test]
    fn the_band_is_the_fifth_of_the_chart_the_pointer_is_in() {
        let at = |x: f32, y: f32| band_of(Some(chart()), Some(Pos2::new(x, y)));
        assert_eq!(at(200.0, 50.0), Some(1), "the top edge");
        assert_eq!(at(200.0, 149.9), Some(1));
        assert_eq!(at(200.0, 150.0), Some(2));
        assert_eq!(at(100.0, 300.0), Some(3), "the left edge");
        assert_eq!(at(300.0, 449.0), Some(4));
        assert_eq!(at(200.0, 450.0), Some(5));
        assert_eq!(at(200.0, 550.0), Some(5), "the bottom edge");
        // Off the chart, without a pointer or without a chart: no band.
        assert_eq!(at(99.0, 300.0), None);
        assert_eq!(at(200.0, 551.0), None);
        assert_eq!(at(200.0, 49.0), None);
        assert_eq!(band_of(Some(chart()), None), None);
        assert_eq!(band_of(None, Some(Pos2::new(200.0, 300.0))), None);
        let flat = Rect::from_min_max(Pos2::new(0.0, 10.0), Pos2::new(100.0, 10.0));
        assert_eq!(band_of(Some(flat), Some(Pos2::new(50.0, 10.0))), None);
        assert_eq!(
            still_path(Path::new("pack"), 3, Scale::X2),
            Path::new("pack").join("gaze").join("gaze_3@2x.png")
        );
    }
}
