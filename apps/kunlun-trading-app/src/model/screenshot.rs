//! Screenshots of the window ([`crate::ui::screenshot`]): what is taken (the whole window or the
//! price chart) and what becomes of it (copied to the clipboard or saved), the part of the
//! window's pixels the chart takes, and the PNG file a screenshot is saved to.
//!
//! Screenshots are saved in `screenshots/` next to the executable, created when missing, as
//! `<symbol>_<YYYYMMDD>_<HHMMSS>.png`: the chart's symbol (`kunlun` without one) and the time the
//! status bar clock showed when the screenshot was picked (UTC+8). Another screenshot within the
//! same second is `<symbol>_<YYYYMMDD>_<HHMMSS>_2.png`, then `_3`, and so on; an existing file is
//! never overwritten. The image is the window's pixels as drawn, made opaque, and saved as RGB.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use image::codecs::png::PngEncoder;
use image::{ExtendedColorType, ImageEncoder};

use super::timefmt::shot_stamp;

/// Directory next to the executable the screenshots are saved in.
pub const DIR: &str = "screenshots";

/// First part of a screenshot's name while the chart shows no symbol.
pub const NO_SYMBOL: &str = "kunlun";

/// Names tried for screenshots of the same second before saving gives up.
const MAX_SAME_SECOND: u32 = 999;

/// What a screenshot takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShotTarget {
    /// The whole window
    Window,
    /// The price chart's area: its title, last price, header controls, plot and axes
    Chart,
}

impl ShotTarget {
    /// Name in the system log.
    pub fn tag(self) -> &'static str {
        match self {
            ShotTarget::Window => "window",
            ShotTarget::Chart => "chart",
        }
    }
}

/// What becomes of a screenshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShotAction {
    /// Put on the clipboard
    Copy,
    /// Saved as a PNG file
    Save,
}

impl ShotAction {
    /// Name in the system log.
    pub fn tag(self) -> &'static str {
        match self {
            ShotAction::Copy => "copy",
            ShotAction::Save => "save",
        }
    }
}

/// A screenshot picked: what it takes, what becomes of it, and the name it is saved under without
/// the extension ([`file_stem`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShotRequest {
    pub target: ShotTarget,
    pub action: ShotAction,
    pub stem: String,
}

impl ShotRequest {
    /// A screenshot picked at `us` (unix microseconds) while the chart shows `symbol`.
    pub fn new(target: ShotTarget, action: ShotAction, symbol: Option<&str>, us: u64) -> Self {
        Self {
            target,
            action,
            stem: file_stem(symbol, us),
        }
    }
}

/// `<symbol>_<YYYYMMDD>_<HHMMSS>` at UTC+8: the name of a screenshot taken at `us` while the chart
/// shows `symbol`, without the extension. A character a file name should not hold becomes `_`;
/// without a symbol the name starts with [`NO_SYMBOL`].
pub fn file_stem(symbol: Option<&str>, us: u64) -> String {
    let symbol = symbol.map(str::trim).filter(|s| !s.is_empty()).map(safe_name);
    format!("{}_{}", symbol.as_deref().unwrap_or(NO_SYMBOL), shot_stamp(us))
}

/// `text` with every character other than ASCII letters, digits, `.` and `-` replaced by `_`.
fn safe_name(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// File name of the `n`th file saved under `stem` with the extension `ext` (counting from 1):
/// `stem.png`, then `stem_2.png`, `stem_3.png`, ….
pub fn file_name(stem: &str, n: u32, ext: &str) -> String {
    if n <= 1 {
        format!("{stem}.{ext}")
    } else {
        format!("{stem}_{n}.{ext}")
    }
}

/// A rectangle of an image, in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PixelRect {
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
}

impl PixelRect {
    /// The whole of an image of `size` pixels (width, height).
    pub fn whole(size: [usize; 2]) -> Self {
        Self {
            x: 0,
            y: 0,
            w: size[0],
            h: size[1],
        }
    }
}

/// The pixels of the rectangle `[left, top, right, bottom]`, in points, at `ppp` pixels per point,
/// within an image of `size` pixels (width, height). Each edge is rounded to the nearest pixel and
/// kept inside the image; `None` when nothing of the rectangle is left.
pub fn pixel_rect(points: [f32; 4], ppp: f32, size: [usize; 2]) -> Option<PixelRect> {
    // `as` saturates: a negative or NaN edge becomes 0.
    let px = |v: f32, max: usize| ((v * ppp).round() as usize).min(max);
    let (left, top) = (px(points[0], size[0]), px(points[1], size[1]));
    let (right, bottom) = (px(points[2], size[0]), px(points[3], size[1]));
    (right > left && bottom > top).then_some(PixelRect {
        x: left,
        y: top,
        w: right - left,
        h: bottom - top,
    })
}

/// The pixels of `rect` in `rgba`, an RGBA image `width` pixels wide, made opaque: the window has
/// no transparent parts, and the alpha the window's pixels are read back with is not meant to be
/// shown. Rows the image does not hold are left out.
pub fn crop_opaque(rgba: &[u8], width: usize, rect: PixelRect) -> Vec<u8> {
    let mut out = Vec::with_capacity(rect.w * rect.h * 4);
    for row in rect.y..rect.y + rect.h {
        let start = (row * width + rect.x) * 4;
        match rgba.get(start..start + rect.w * 4) {
            Some(line) => out.extend_from_slice(line),
            None => break,
        }
    }
    for px in out.as_chunks_mut::<4>().0 {
        px[3] = u8::MAX;
    }
    out
}

/// Encodes the opaque RGBA image `rgba` of `size` pixels (width, height) as an RGB PNG and writes
/// it into `dir`, created when missing, under the first name of `stem` no file has yet
/// ([`file_name`]); returns the file's path. A file that could not be written whole is removed.
pub fn save_png(dir: &Path, stem: &str, size: [usize; 2], rgba: &[u8]) -> io::Result<PathBuf> {
    save_new(dir, stem, "png", &encode_png(size, rgba)?)
}

/// Writes `bytes` into `dir`, created when missing, under the first name of `stem` with the
/// extension `ext` no file has yet ([`file_name`]); returns the file's path. A file that could not
/// be written whole is removed.
pub fn save_new(dir: &Path, stem: &str, ext: &str, bytes: &[u8]) -> io::Result<PathBuf> {
    fs::create_dir_all(dir)?;
    for n in 1..=MAX_SAME_SECOND {
        let path = dir.join(file_name(stem, n, ext));
        let mut file = match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        };
        if let Err(e) = file.write_all(bytes) {
            drop(file);
            let _ = fs::remove_file(&path);
            return Err(e);
        }
        return Ok(path);
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        format!(
            "{} to {} exist",
            file_name(stem, 1, ext),
            file_name(stem, MAX_SAME_SECOND, ext)
        ),
    ))
}

/// The opaque RGBA image `rgba` of `size` pixels (width, height) as an RGB PNG.
pub fn encode_png([width, height]: [usize; 2], rgba: &[u8]) -> io::Result<Vec<u8>> {
    let pixels = width
        .checked_mul(height)
        .filter(|n| n.checked_mul(4) == Some(rgba.len()));
    if pixels.is_none_or(|n| n == 0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{width}x{height} pixels, {} bytes", rgba.len()),
        ));
    }
    let size =
        |v: usize| u32::try_from(v).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, format!("{v} pixels")));
    let rgb: Vec<u8> = rgba
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|p| [p[0], p[1], p[2]])
        .collect();
    let mut png = Vec::new();
    PngEncoder::new(&mut png)
        .write_image(&rgb, size(width)?, size(height)?, ExtendedColorType::Rgb8)
        .map_err(io::Error::other)?;
    Ok(png)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-11-17 06:30:25.5 UTC, 14:30:25 at UTC+8
    const TS: u64 = 1_794_897_025_500_000;

    #[test]
    fn a_screenshot_is_named_after_the_chart_s_symbol_and_the_clock() {
        assert_eq!(file_stem(Some("600519"), TS), "600519_20261117_143025");
        assert_eq!(file_stem(Some(" 600519.SH "), TS), "600519.SH_20261117_143025");
        assert_eq!(
            file_stem(Some("EUR/USD"), TS),
            "EUR_USD_20261117_143025",
            "no directory separator"
        );
        assert_eq!(
            file_stem(Some("a:b*c?\"<>|茅台"), TS),
            "a_b_c________20261117_143025",
            "nor anything Windows refuses"
        );
        assert_eq!(file_stem(None, TS), "kunlun_20261117_143025");
        assert_eq!(file_stem(Some("  "), TS), "kunlun_20261117_143025");
        let req = ShotRequest::new(ShotTarget::Chart, ShotAction::Save, Some("600519"), TS);
        assert_eq!(req.stem, "600519_20261117_143025");
        assert_eq!(
            (file_name(&req.stem, 1, "png"), file_name(&req.stem, 2, "png")),
            (
                "600519_20261117_143025.png".to_string(),
                "600519_20261117_143025_2.png".to_string()
            )
        );
        assert_eq!(
            file_name("plan_A001_20261117_143025", 3, "pdf"),
            "plan_A001_20261117_143025_3.pdf"
        );
    }

    #[test]
    fn the_chart_s_points_become_pixels_inside_the_image() {
        let size = [1600, 1000];
        assert_eq!(
            pixel_rect([10.0, 20.0, 110.0, 70.0], 1.0, size),
            Some(PixelRect {
                x: 10,
                y: 20,
                w: 100,
                h: 50
            })
        );
        // At 125 % the edges round to the nearest pixel.
        assert_eq!(
            pixel_rect([10.3, 20.0, 110.5, 70.2], 1.25, size),
            Some(PixelRect {
                x: 13,
                y: 25,
                w: 125,
                h: 63
            })
        );
        // Edges past the image are kept inside it, also after the window shrank.
        assert_eq!(
            pixel_rect([-5.0, 900.0, 1700.0, 1100.0], 1.0, size),
            Some(PixelRect {
                x: 0,
                y: 900,
                w: 1600,
                h: 100
            })
        );
        assert_eq!(
            pixel_rect([1700.0, 0.0, 1800.0, 50.0], 1.0, size),
            None,
            "nothing of it inside"
        );
        assert_eq!(
            pixel_rect([10.0, 10.0, 10.2, 50.0], 1.0, size),
            None,
            "no whole pixel wide"
        );
        assert_eq!(
            pixel_rect([f32::NAN, 0.0, 10.0, 10.0], 1.0, size),
            Some(PixelRect {
                x: 0,
                y: 0,
                w: 10,
                h: 10
            })
        );
        assert_eq!(
            PixelRect::whole(size),
            PixelRect {
                x: 0,
                y: 0,
                w: 1600,
                h: 1000
            }
        );
    }

    /// A 4×3 RGBA image whose pixel at (x, y) is `[x, y, 9, alpha]`.
    fn grid(alpha: u8) -> Vec<u8> {
        (0..3u8)
            .flat_map(|y| (0..4u8).flat_map(move |x| [x, y, 9, alpha]))
            .collect()
    }

    #[test]
    fn a_crop_takes_its_rows_and_is_opaque() {
        let cut = crop_opaque(&grid(0), 4, PixelRect { x: 1, y: 1, w: 2, h: 2 });
        assert_eq!(cut, vec![1, 1, 9, 255, 2, 1, 9, 255, 1, 2, 9, 255, 2, 2, 9, 255]);
        assert_eq!(crop_opaque(&grid(7), 4, PixelRect::whole([4, 3])).len(), 48);
        // A rectangle reaching past the image's rows keeps those it has.
        assert_eq!(crop_opaque(&grid(7), 4, PixelRect { x: 0, y: 2, w: 4, h: 5 }).len(), 16);
    }

    #[test]
    fn a_screenshot_is_saved_as_png_without_overwriting_one() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join(DIR);
        let rgba = crop_opaque(&grid(0), 4, PixelRect::whole([4, 3]));
        let first = save_png(&dir, "600519_20261117_143025", [4, 3], &rgba).unwrap();
        assert_eq!(
            first,
            dir.join("600519_20261117_143025.png"),
            "the directory is created"
        );
        let second = save_png(&dir, "600519_20261117_143025", [4, 3], &rgba).unwrap();
        assert_eq!(
            second,
            dir.join("600519_20261117_143025_2.png"),
            "the same second gets _2"
        );
        let third = save_png(&dir, "600519_20261117_143025", [4, 3], &rgba).unwrap();
        assert_eq!(third, dir.join("600519_20261117_143025_3.png"));

        let read = image::load_from_memory(&fs::read(&first).unwrap()).unwrap();
        assert_eq!(
            (read.width(), read.height(), read.color()),
            (4, 3, image::ColorType::Rgb8)
        );
        let rgb = read.to_rgb8();
        assert_eq!(rgb.get_pixel(2, 1).0, [2, 1, 9]);
        assert_eq!(rgb.get_pixel(3, 2).0, [3, 2, 9]);
    }

    #[test]
    fn an_image_that_does_not_fit_its_size_is_not_saved() {
        let tmp = tempfile::tempdir().unwrap();
        let rgba = grid(255);
        for size in [[4, 4], [0, 3], [usize::MAX, 2]] {
            let e = save_png(tmp.path(), "x", size, &rgba).unwrap_err();
            assert_eq!(e.kind(), io::ErrorKind::InvalidInput, "{size:?}");
        }
        assert!(
            fs::read_dir(tmp.path()).unwrap().next().is_none(),
            "no file left behind"
        );
    }
}
