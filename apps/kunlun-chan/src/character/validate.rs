//! Checks a character pack before it is used: every clip of `character.toml` is there at 1x and 2x
//! with the right size, an alpha channel, frame delays and a length that make sense, a loop that
//! ends where it began, a one-shot clip that ends where the calm clip begins, a total that fits the
//! memory budget, and the licence files. A pack may also hold the stills of the eyes that follow
//! the pointer (`gaze/`) and of the hand that points at a price (`point/`): without a set's folder
//! there is nothing to check; with any of its stills, all of them (five, ten) must be there at 1x
//! and 2x with the right size and an alpha channel.
//!
//! The checks are pure functions of the pack's folder. `kunlun-chan --check-character <folder>`
//! runs them without a window and exits with 0 when the pack has no problem (warnings do not fail
//! it), 1 when it has one and 2 when the folder cannot be read at all.

use std::fmt::Write as _;
use std::path::Path;

use super::loader::{decode_file, Decoded, Scale};
use super::manifest::{ClipId, ClipKind, Manifest};
use super::still::{still_path, StillSet};

/// The command-line flag that checks a pack and exits.
pub const FLAG: &str = "--check-character";

/// What the command line asks of the check: `None` without the flag, `Some(None)` with the flag and
/// no folder after it, else the folder.
pub fn flag_value(args: &[std::ffi::OsString]) -> Option<Option<std::path::PathBuf>> {
    let at = args.iter().position(|a| a == FLAG)?;
    Some(
        args.get(at + 1)
            .filter(|a| !a.to_string_lossy().starts_with("--"))
            .map(std::path::PathBuf::from),
    )
}

/// The licence file every pack needs.
pub const LICENSE_FILE: &str = "LICENSE";
/// The credits file every pack needs.
pub const CREDITS_FILE: &str = "CREDITS.md";

/// What a pack has to meet.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Limits {
    /// Width and height of a 1x clip; a 2x clip is twice as large
    pub size_1x: (usize, usize),
    /// Whether the 2x files are required
    pub require_2x: bool,
    /// The shortest and longest delay of a frame that is not a problem, in milliseconds
    pub delay_ms: (u32, u32),
    /// A loop is this long, in seconds, within the range, or it is told as a warning
    pub loop_secs: (f64, f64),
    /// A one-shot clip is this long, in seconds, within the range, or it is told as a warning
    pub once_secs: (f64, f64),
    /// A clip shorter or longer than this, in seconds, is a problem
    pub absurd_secs: (f64, f64),
    /// The mean difference between the last and the first frame of a loop, over the channels
    /// (0 to 255), at most
    pub loop_diff: f64,
    /// The same between the last frame of a one-shot clip and the first frame of the calm clip
    pub once_diff: f64,
    /// The same between a gaze still at 1x and the first frame of the calm clip, above which a
    /// warning is told
    pub gaze_diff: f64,
    /// The same for a pointing still, looser: its arm moves as well as its eyes
    pub point_diff: f64,
    /// The decoded frames of all clips at 1x, in bytes, at most
    pub total_bytes: usize,
    /// One file at 1x, in bytes, at most
    pub file_bytes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            size_1x: (330, 480),
            require_2x: true,
            delay_ms: (40, 250),
            loop_secs: (2.0, 3.0),
            once_secs: (1.0, 1.5),
            absurd_secs: (0.1, 8.0),
            loop_diff: 15.0,
            once_diff: 15.0,
            gaze_diff: 15.0,
            point_diff: 30.0,
            total_bytes: 150 * 1024 * 1024,
            file_bytes: 1_500_000,
        }
    }
}

/// What was found of one clip at 1x.
#[derive(Debug, Clone, PartialEq)]
pub struct ClipStat {
    /// The clip
    pub clip: ClipId,
    /// Its frames
    pub frames: usize,
    /// Its length in milliseconds
    pub total_ms: u64,
    /// What its frames take decoded
    pub bytes: usize,
    /// The size of its file
    pub file_bytes: u64,
    /// How far its end is from where it should end: from its own first frame for a loop, from the
    /// first frame of `idle_calm` for a one-shot clip (mean difference over the channels, 0 to 255)
    pub gap: Option<f64>,
}

/// What was found of a set of stills at 1x.
#[derive(Debug, Clone, PartialEq)]
pub struct StillStat {
    /// The stills that could be read
    pub stills: usize,
    /// What they take decoded
    pub bytes: usize,
    /// The largest difference of one of them from the first frame of `idle_calm` (mean over the
    /// channels, 0 to 255)
    pub gap: Option<f64>,
}

/// What the checks found.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Report {
    /// What makes the pack unusable
    pub problems: Vec<String>,
    /// What deserves a look
    pub warnings: Vec<String>,
    /// The clips found, at 1x
    pub stats: Vec<ClipStat>,
    /// The gaze stills, when the pack has some
    pub gaze: Option<StillStat>,
    /// The pointing stills, when the pack has some
    pub point: Option<StillStat>,
}

impl Report {
    /// Whether the pack has no problem.
    pub fn ok(&self) -> bool {
        self.problems.is_empty()
    }

    /// The report as lines of text for the command line.
    pub fn text(&self) -> String {
        let mut out = String::new();
        for s in &self.stats {
            let _ = writeln!(
                out,
                "{:<11} {:>3} frames {:>5} ms {:>7.1} MiB decoded {:>7.1} KiB file  end gap {}",
                s.clip.name(),
                s.frames,
                s.total_ms,
                s.bytes as f64 / (1024.0 * 1024.0),
                s.file_bytes as f64 / 1024.0,
                s.gap.map_or_else(|| "-".to_string(), |g| format!("{g:.1}"))
            );
        }
        let total: usize = self.stats.iter().map(|s| s.bytes).sum();
        let _ = writeln!(out, "decoded at 1x: {:.1} MiB", total as f64 / (1024.0 * 1024.0));
        for (set, stat) in [(StillSet::Gaze, &self.gaze), (StillSet::Point, &self.point)] {
            if let Some(g) = stat {
                let _ = writeln!(
                    out,
                    "{:<11} {:>3} stills    {:>7.1} MiB decoded at 1x  gap to idle_calm {}",
                    set.name(),
                    g.stills,
                    g.bytes as f64 / (1024.0 * 1024.0),
                    g.gap.map_or_else(|| "-".to_string(), |g| format!("{g:.1}"))
                );
            }
        }
        for w in &self.warnings {
            let _ = writeln!(out, "warning: {w}");
        }
        for p in &self.problems {
            let _ = writeln!(out, "problem: {p}");
        }
        let _ = writeln!(out, "{}", if self.ok() { "ok" } else { "the pack has problems" });
        out
    }
}

/// The mean difference of two pictures of one size over their four channels, 0 to 255.
fn mean_diff(a: &egui::ColorImage, b: &egui::ColorImage) -> f64 {
    let total: u64 = a
        .pixels
        .iter()
        .zip(&b.pixels)
        .map(|(p, q)| {
            p.to_array()
                .iter()
                .zip(q.to_array())
                .map(|(x, y)| u64::from(x.abs_diff(y)))
                .sum::<u64>()
        })
        .sum();
    total as f64 / (a.pixels.len().max(1) as f64 * 4.0)
}

/// Whether `image` has a pixel that is not opaque.
fn has_transparency(image: &egui::ColorImage) -> bool {
    image.pixels.iter().any(|p| p.a() < 255)
}

/// Decodes `clip` at `scale` and checks what a single file must meet; `None` when it cannot be used.
fn load(
    dir: &Path,
    manifest: &Manifest,
    clip: ClipId,
    scale: Scale,
    limits: &Limits,
    report: &mut Report,
) -> Option<(Decoded, u64)> {
    let path = manifest.clip_path(dir, clip, scale);
    let tag = format!("{}@{}", clip.name(), scale.tag());
    let Ok(meta) = std::fs::metadata(&path) else {
        if scale == Scale::X1 || limits.require_2x {
            report.problems.push(format!("{tag}: {} is missing", path.display()));
        }
        return None;
    };
    let decoded = match decode_file(clip, &path) {
        Ok(d) => d,
        Err(e) => {
            report.problems.push(format!("{tag}: cannot be decoded ({e})"));
            return None;
        }
    };
    let factor = if scale == Scale::X2 { 2 } else { 1 };
    let want = [limits.size_1x.0 * factor, limits.size_1x.1 * factor];
    if let Some((image, _)) = decoded.frames.iter().find(|(i, _)| i.size != want) {
        report.problems.push(format!(
            "{tag}: a frame is {}x{}, not {}x{}",
            image.size[0], image.size[1], want[0], want[1]
        ));
        return None;
    }
    if !decoded.frames.first().is_some_and(|(i, _)| has_transparency(i)) {
        report.problems.push(format!(
            "{tag}: the first frame has no transparent pixel (no alpha channel?)"
        ));
    }
    Some((decoded, meta.len()))
}

/// Checks the pack in `dir` whose manifest is `manifest` against the built-in [`Limits`].
pub fn validate(dir: &Path, manifest: &Manifest) -> Report {
    validate_with(dir, manifest, &Limits::default())
}

/// Checks the pack in `dir` whose manifest is `manifest` against `limits`.
pub fn validate_with(dir: &Path, manifest: &Manifest, limits: &Limits) -> Report {
    let mut report = Report::default();
    let mut firsts: Vec<(ClipId, egui::ColorImage)> = Vec::new();
    let mut lasts: Vec<(ClipId, egui::ColorImage)> = Vec::new();
    for clip in ClipId::ALL {
        let Some(spec) = manifest.clips.get(&clip) else {
            report
                .problems
                .push(format!("{}: the manifest does not list it", clip.name()));
            continue;
        };
        // The 2x file is checked on its own and tells nothing more.
        load(dir, manifest, clip, Scale::X2, limits, &mut report);
        let Some((decoded, file_bytes)) = load(dir, manifest, clip, Scale::X1, limits, &mut report) else {
            continue;
        };
        let frames = decoded.frames.len();
        let total_ms: u64 = decoded.frames.iter().map(|(_, ms)| u64::from(*ms)).sum();
        let tag = format!("{}@1x", clip.name());
        if let Some((_, ms)) = decoded
            .frames
            .iter()
            .find(|(_, ms)| *ms < limits.delay_ms.0 || *ms > limits.delay_ms.1)
        {
            report.problems.push(format!(
                "{tag}: a frame lasts {ms} ms, not between {} and {} ms",
                limits.delay_ms.0, limits.delay_ms.1
            ));
        }
        if frames < 2 {
            report
                .problems
                .push(format!("{tag}: {frames} frame, an animation needs two or more"));
        }
        let secs = total_ms as f64 / 1000.0;
        let (spec_secs, word) = match spec.kind {
            ClipKind::Loop => (limits.loop_secs, "loop"),
            ClipKind::Once => (limits.once_secs, "one-shot clip"),
        };
        if secs < limits.absurd_secs.0 || secs > limits.absurd_secs.1 {
            report.problems.push(format!("{tag}: the {word} is {secs:.2} s long"));
        } else if secs < spec_secs.0 || secs > spec_secs.1 {
            report.warnings.push(format!(
                "{tag}: the {word} is {secs:.2} s long, the pack is meant to have {:.1} to {:.1} s",
                spec_secs.0, spec_secs.1
            ));
        }
        if file_bytes > limits.file_bytes {
            report.problems.push(format!(
                "{tag}: the file takes {file_bytes} bytes, at most {}",
                limits.file_bytes
            ));
        }
        report.stats.push(ClipStat {
            clip,
            frames,
            total_ms,
            bytes: decoded.bytes,
            file_bytes,
            gap: None,
        });
        if let (Some((first, _)), Some((last, _))) = (decoded.frames.first(), decoded.frames.last()) {
            if spec.kind == ClipKind::Loop && frames >= 2 {
                let d = mean_diff(first, last);
                if let Some(stat) = report.stats.last_mut() {
                    stat.gap = Some(d);
                }
                if d > limits.loop_diff {
                    report.problems.push(format!(
                        "{tag}: the last frame differs from the first by {d:.1}, at most {} for a loop",
                        limits.loop_diff
                    ));
                }
            }
            firsts.push((clip, first.clone()));
            lasts.push((clip, last.clone()));
        }
    }
    let calm_first = firsts.iter().find(|(c, _)| *c == ClipId::IdleCalm).map(|(_, i)| i);
    if let Some(calm) = calm_first {
        for (clip, last) in &lasts {
            if manifest.is_once(*clip) {
                let d = mean_diff(last, calm);
                if let Some(stat) = report.stats.iter_mut().find(|s| s.clip == *clip) {
                    stat.gap = Some(d);
                }
                if d > limits.once_diff {
                    report.problems.push(format!(
                        "{}@1x: the last frame differs from the first of idle_calm by {d:.1}, at most {}",
                        clip.name(),
                        limits.once_diff
                    ));
                }
            }
        }
    }
    report.gaze = check_stills(dir, StillSet::Gaze, limits, calm_first, &mut report);
    report.point = check_stills(dir, StillSet::Point, limits, calm_first, &mut report);
    let total: usize = report.stats.iter().map(|s| s.bytes).sum();
    if total > limits.total_bytes {
        report.problems.push(format!(
            "the clips take {:.1} MiB decoded at 1x, at most {:.1} MiB",
            total as f64 / (1024.0 * 1024.0),
            limits.total_bytes as f64 / (1024.0 * 1024.0)
        ));
    }
    for file in [LICENSE_FILE, CREDITS_FILE] {
        match std::fs::read_to_string(dir.join(file)) {
            Ok(t) if !t.trim().is_empty() => {}
            Ok(_) => report.problems.push(format!("{file} is empty")),
            Err(_) => report.problems.push(format!("{file} is missing")),
        }
    }
    report
}

/// What a set of stills shows, for the reports: what is lost without it, and what a still moves
/// of the first frame of `idle_calm`.
fn still_words(set: StillSet) -> (&'static str, &'static str) {
    match set {
        StillSet::Gaze => ("the eyes do not follow the pointer", "only the eyes"),
        StillSet::Point => (
            "she does not point at a price set on the chart",
            "only the arm and the eyes",
        ),
    }
}

/// Checks the stills of `set` in the pack in `dir` and returns what was found of them. Without the
/// set's folder there is nothing to check; a folder without any of the stills is told as a warning.
/// Otherwise every still must be there at 1x and 2x, of the clips' size, with an alpha channel and
/// a transparent pixel; a still at 1x far from `calm`, the first frame of `idle_calm`, is told as a
/// warning.
fn check_stills(
    dir: &Path,
    set: StillSet,
    limits: &Limits,
    calm: Option<&egui::ColorImage>,
    report: &mut Report,
) -> Option<StillStat> {
    if !dir.join(set.name()).is_dir() {
        return None;
    }
    let (lost, moved) = still_words(set);
    let max_diff = match set {
        StillSet::Gaze => limits.gaze_diff,
        StillSet::Point => limits.point_diff,
    };
    let count = set.count();
    let stills: Vec<(u8, Scale)> = [Scale::X1, Scale::X2]
        .into_iter()
        .flat_map(|scale| (1..=count).map(move |band| (band, scale)))
        .collect();
    if !stills
        .iter()
        .any(|(band, scale)| still_path(dir, set, *band, *scale).exists())
    {
        report.warnings.push(format!(
            "{}/ holds none of the stills {}.png to {}.png: {lost}",
            set.name(),
            set.tag(1, Scale::X1),
            set.tag(count, Scale::X2)
        ));
        return None;
    }
    let mut stat = StillStat {
        stills: 0,
        bytes: 0,
        gap: None,
    };
    for (band, scale) in stills {
        let path = still_path(dir, set, band, scale);
        let tag = set.tag(band, scale);
        if !path.is_file() {
            report.problems.push(format!(
                "{tag}: {} is missing; a {} set needs all {count} stills at 1x and 2x",
                path.display(),
                set.name()
            ));
            continue;
        }
        let image = match image::open(&path) {
            Ok(i) => i,
            Err(e) => {
                report.problems.push(format!("{tag}: cannot be decoded ({e})"));
                continue;
            }
        };
        let factor = if scale == Scale::X2 { 2 } else { 1 };
        let want = [limits.size_1x.0 * factor, limits.size_1x.1 * factor];
        let size = [image.width() as usize, image.height() as usize];
        if size != want {
            report.problems.push(format!(
                "{tag}: the still is {}x{}, not {}x{}",
                size[0], size[1], want[0], want[1]
            ));
            continue;
        }
        if !image.color().has_alpha() {
            report
                .problems
                .push(format!("{tag}: the still has no alpha channel ({:?})", image.color()));
            continue;
        }
        let rgba = image.to_rgba8();
        if rgba.pixels().all(|p| p[3] == 255) {
            report
                .problems
                .push(format!("{tag}: the still has no transparent pixel"));
        }
        if scale != Scale::X1 {
            continue;
        }
        stat.stills += 1;
        stat.bytes += size[0] * size[1] * 4;
        if let Some(calm) = calm.filter(|c| c.size == size) {
            let d = mean_diff(&egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()), calm);
            stat.gap = Some(stat.gap.map_or(d, |g| g.max(d)));
            if d > max_diff {
                report.warnings.push(format!(
                    "{tag}: the still differs from the first frame of idle_calm by {d:.1}, more than \
                     {max_diff}; a still is that frame with {moved} moved"
                ));
            }
        }
    }
    Some(stat)
}

/// The exit code and the text of `kunlun-chan --check-character <folder>`: the folder's manifest
/// is read (the built-in one without a `character.toml`) and the pack checked.
pub fn check_folder(dir: &Path) -> (u8, String) {
    if !dir.is_dir() {
        return (2, format!("{} is not a folder\n", dir.display()));
    }
    let (manifest, note) = Manifest::load(dir);
    let mut report = validate(dir, &manifest);
    if let Some(note) = note {
        report
            .problems
            .insert(0, format!("character.toml cannot be read: {note}"));
    }
    let code = if report.ok() { 0 } else { 1 };
    (code, report.text())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::character::gaze::{self, BANDS, GAZE_DIR};
    use crate::character::point;

    /// The fixtures are 16 by 16 pixels.
    fn mini() -> Limits {
        Limits {
            size_1x: (16, 16),
            require_2x: false,
            loop_diff: 255.0,
            once_diff: 255.0,
            delay_ms: (40, 250),
            absurd_secs: (0.1, 8.0),
            ..Limits::default()
        }
    }

    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures")
            .join(name)
    }

    /// A pack of the two fixtures in a new folder: every loop clip is `mini_loop`, every one-shot
    /// clip `mini_once`, with the licence files.
    fn pack() -> (tempfile::TempDir, Manifest) {
        let dir = tempfile::tempdir().unwrap();
        let manifest = Manifest::default();
        std::fs::create_dir_all(dir.path().join("clips")).unwrap();
        for clip in ClipId::ALL {
            let from = fixture(if manifest.is_once(clip) {
                "mini_once.webp"
            } else {
                "mini_loop.webp"
            });
            std::fs::copy(from, manifest.clip_path(dir.path(), clip, Scale::X1)).unwrap();
        }
        std::fs::write(dir.path().join(LICENSE_FILE), "licence").unwrap();
        std::fs::write(dir.path().join(CREDITS_FILE), "credits").unwrap();
        (dir, manifest)
    }

    fn mentions(list: &[String], needle: &str) -> bool {
        list.iter().any(|l| l.contains(needle))
    }

    #[test]
    fn a_complete_pack_passes_and_reports_each_clip() {
        let (dir, manifest) = pack();
        let report = validate_with(dir.path(), &manifest, &mini());
        assert!(report.ok(), "{}", report.text());
        assert_eq!(report.stats.len(), 9);
        let calm = report.stats.iter().find(|s| s.clip == ClipId::IdleCalm).unwrap();
        assert_eq!((calm.frames, calm.total_ms, calm.bytes), (3, 320, 3 * 16 * 16 * 4));
        // The clips are shorter than a pack is meant to be: told, not failed.
        assert!(
            mentions(&report.warnings, "meant to have 2.0 to 3.0 s"),
            "{:?}",
            report.warnings
        );
        assert!(report.text().ends_with("ok\n"));
    }

    #[test]
    fn a_missing_file_a_wrong_size_and_a_broken_file_are_problems() {
        let (dir, manifest) = pack();
        std::fs::remove_file(manifest.clip_path(dir.path(), ClipId::Thinking, Scale::X1)).unwrap();
        std::fs::write(
            manifest.clip_path(dir.path(), ClipId::Talking, Scale::X1),
            b"not a webp",
        )
        .unwrap();
        let report = validate_with(dir.path(), &manifest, &mini());
        assert!(mentions(&report.problems, "thinking@1x: ") && mentions(&report.problems, "is missing"));
        assert!(
            mentions(&report.problems, "talking@1x: cannot be decoded"),
            "{:?}",
            report.problems
        );
        assert!(!report.ok());
        // Another size is wrong everywhere.
        let (dir, manifest) = pack();
        let big = Limits {
            size_1x: (330, 480),
            ..mini()
        };
        let report = validate_with(dir.path(), &manifest, &big);
        assert!(
            mentions(&report.problems, "a frame is 16x16, not 330x480"),
            "{:?}",
            report.problems
        );
    }

    #[test]
    fn the_2x_files_are_required_when_asked_for_and_must_be_twice_as_large() {
        let (dir, manifest) = pack();
        let strict = Limits {
            require_2x: true,
            ..mini()
        };
        let report = validate_with(dir.path(), &manifest, &strict);
        assert!(mentions(&report.problems, "idle_calm@2x: ") && mentions(&report.problems, "is missing"));
        // A 2x file of the size of the 1x one is wrong.
        std::fs::copy(
            fixture("mini_loop.webp"),
            manifest.clip_path(dir.path(), ClipId::IdleCalm, Scale::X2),
        )
        .unwrap();
        let report = validate_with(dir.path(), &manifest, &strict);
        assert!(
            mentions(&report.problems, "idle_calm@2x: a frame is 16x16, not 32x32"),
            "{:?}",
            report.problems
        );
    }

    #[test]
    fn a_loop_that_does_not_end_where_it_began_and_a_jump_back_to_the_calm_clip_are_problems() {
        let (dir, manifest) = pack();
        // The loop's shades run from 90 to 230: a mean difference of well over 5.
        let tight = Limits {
            loop_diff: 5.0,
            once_diff: 5.0,
            ..mini()
        };
        let report = validate_with(dir.path(), &manifest, &tight);
        assert!(mentions(
            &report.problems,
            "idle_calm@1x: the last frame differs from the first by"
        ));
        assert!(
            mentions(
                &report.problems,
                "happy@1x: the last frame differs from the first of idle_calm"
            ),
            "{:?}",
            report.problems
        );
        // Without the tight limits the same pack passes.
        assert!(validate_with(dir.path(), &manifest, &mini()).ok());
    }

    #[test]
    fn delays_lengths_and_the_memory_budget_are_checked() {
        let (dir, manifest) = pack();
        let report = validate_with(
            dir.path(),
            &manifest,
            &Limits {
                delay_ms: (90, 250),
                ..mini()
            },
        );
        assert!(mentions(
            &report.problems,
            "a frame lasts 80 ms, not between 90 and 250 ms"
        ));
        // The one-shot fixture lasts 0.2 s: too short for any pack.
        let report = validate_with(
            dir.path(),
            &manifest,
            &Limits {
                absurd_secs: (0.25, 8.0),
                ..mini()
            },
        );
        assert!(
            mentions(&report.problems, "the one-shot clip is 0.20 s long"),
            "{:?}",
            report.problems
        );
        let report = validate_with(
            dir.path(),
            &manifest,
            &Limits {
                total_bytes: 1_000,
                file_bytes: 100,
                ..mini()
            },
        );
        assert!(mentions(&report.problems, "the clips take"));
        assert!(mentions(&report.problems, "the file takes"));
    }

    #[test]
    fn the_licence_files_are_required() {
        let (dir, manifest) = pack();
        std::fs::remove_file(dir.path().join(CREDITS_FILE)).unwrap();
        std::fs::write(dir.path().join(LICENSE_FILE), " \n").unwrap();
        let report = validate_with(dir.path(), &manifest, &mini());
        assert!(mentions(&report.problems, "CREDITS.md is missing"));
        assert!(mentions(&report.problems, "LICENSE is empty"));
    }

    #[test]
    fn the_flag_takes_the_folder_after_it() {
        let args = |list: &[&str]| list.iter().map(std::ffi::OsString::from).collect::<Vec<_>>();
        assert_eq!(flag_value(&args(&["--version"])), None);
        assert_eq!(flag_value(&args(&["--check-character"])), Some(None));
        assert_eq!(flag_value(&args(&["--check-character", "--version"])), Some(None));
        assert_eq!(
            flag_value(&args(&["--env-file", "x", "--check-character", "some dir"])),
            Some(Some(PathBuf::from("some dir")))
        );
    }

    #[test]
    fn check_folder_gives_the_exit_code_of_the_command_line() {
        let (dir, _) = pack();
        // The 16 by 16 fixtures are not the size of a pack: the command line says so and fails.
        let (code, text) = check_folder(dir.path());
        assert_eq!(code, 1);
        assert!(text.contains("problem: ") && text.ends_with("the pack has problems\n"));
        let (code, text) = check_folder(&dir.path().join("none"));
        assert_eq!(code, 2);
        assert!(text.contains("is not a folder"));
    }

    /// The first frame of the loop fixture, the `idle_calm` of [`pack`], as a picture of `side`
    /// pixels a side.
    fn calm_still(side: u32) -> image::RgbaImage {
        let decoded = decode_file(ClipId::IdleCalm, &fixture("mini_loop.webp")).unwrap();
        let first = &decoded.frames[0].0;
        let raw: Vec<u8> = first.pixels.iter().flat_map(|p| p.to_srgba_unmultiplied()).collect();
        let image = image::RgbaImage::from_raw(16, 16, raw).unwrap();
        image::imageops::resize(&image, side, side, image::imageops::FilterType::Nearest)
    }

    /// Writes the gaze stills of `scales` into the pack `dir`, each the calm frame.
    fn write_gaze(dir: &Path, scales: &[Scale]) {
        std::fs::create_dir_all(dir.join(GAZE_DIR)).unwrap();
        for scale in scales {
            let side = if *scale == Scale::X2 { 32 } else { 16 };
            for band in 1..=BANDS {
                calm_still(side).save(gaze::still_path(dir, band, *scale)).unwrap();
            }
        }
    }

    #[test]
    fn a_pack_without_gaze_stills_is_fine_and_a_complete_set_passes() {
        let (dir, manifest) = pack();
        let report = validate_with(dir.path(), &manifest, &mini());
        assert!(report.ok(), "{}", report.text());
        assert_eq!(report.gaze, None);
        assert!(!report.text().contains("gaze"));
        // An empty folder is no set: told, not failed.
        std::fs::create_dir(dir.path().join(GAZE_DIR)).unwrap();
        let report = validate_with(dir.path(), &manifest, &mini());
        assert!(report.ok(), "{}", report.text());
        assert!(mentions(&report.warnings, "gaze/ holds none of the stills"));
        assert_eq!(report.gaze, None);

        write_gaze(dir.path(), &[Scale::X1, Scale::X2]);
        let report = validate_with(dir.path(), &manifest, &mini());
        assert!(report.ok(), "{}", report.text());
        assert!(!mentions(&report.warnings, "gaze"), "{:?}", report.warnings);
        let gaze = report.gaze.clone().unwrap();
        assert_eq!((gaze.stills, gaze.bytes), (5, 5 * 16 * 16 * 4));
        assert!(gaze.gap.is_some_and(|g| g < 2.0), "{gaze:?}");
        assert!(report.text().contains("gaze          5 stills"), "{}", report.text());
    }

    #[test]
    fn a_partial_or_wrong_gaze_set_is_a_problem() {
        let (dir, manifest) = pack();
        write_gaze(dir.path(), &[Scale::X1]);
        let report = validate_with(dir.path(), &manifest, &mini());
        assert!(!report.ok());
        for band in 1..=BANDS {
            assert!(
                mentions(&report.problems, &format!("gaze_{band}@2x: ")),
                "{:?}",
                report.problems
            );
        }
        assert!(mentions(
            &report.problems,
            "is missing; a gaze set needs all 5 stills at 1x and 2x"
        ));
        assert!(!mentions(&report.problems, "@1x"), "{:?}", report.problems);

        // One still alone is a set that is not complete.
        let (dir, manifest) = pack();
        std::fs::create_dir(dir.path().join(GAZE_DIR)).unwrap();
        calm_still(32).save(gaze::still_path(dir.path(), 4, Scale::X2)).unwrap();
        let report = validate_with(dir.path(), &manifest, &mini());
        assert_eq!(
            report.problems.iter().filter(|p| p.contains("is missing")).count(),
            9,
            "{:?}",
            report.problems
        );

        // A wrong size, no alpha channel, no transparent pixel, a file that is not a picture.
        let (dir, manifest) = pack();
        write_gaze(dir.path(), &[Scale::X1, Scale::X2]);
        calm_still(16).save(gaze::still_path(dir.path(), 3, Scale::X2)).unwrap();
        image::RgbImage::from_pixel(16, 16, image::Rgb([1, 2, 3]))
            .save(gaze::still_path(dir.path(), 2, Scale::X1))
            .unwrap();
        image::RgbaImage::from_pixel(16, 16, image::Rgba([1, 2, 3, 255]))
            .save(gaze::still_path(dir.path(), 5, Scale::X1))
            .unwrap();
        std::fs::write(gaze::still_path(dir.path(), 1, Scale::X2), b"not a png").unwrap();
        let report = validate_with(dir.path(), &manifest, &mini());
        for needle in [
            "gaze_3@2x: the still is 16x16, not 32x32",
            "gaze_2@1x: the still has no alpha channel",
            "gaze_5@1x: the still has no transparent pixel",
            "gaze_1@2x: cannot be decoded",
        ] {
            assert!(mentions(&report.problems, needle), "{needle}: {:?}", report.problems);
        }
        // The opaque still is far from the calm frame: told as well.
        assert!(
            mentions(
                &report.warnings,
                "gaze_5@1x: the still differs from the first frame of idle_calm"
            ),
            "{:?}",
            report.warnings
        );
        assert_eq!(report.gaze.as_ref().map(|g| g.stills), Some(4));
    }

    /// Writes the pointing stills of `scales` into the pack `dir`, each the calm frame.
    fn write_point(dir: &Path, scales: &[Scale]) {
        std::fs::create_dir_all(dir.join(point::POINT_DIR)).unwrap();
        for scale in scales {
            let side = if *scale == Scale::X2 { 32 } else { 16 };
            for band in 1..=point::BANDS {
                calm_still(side).save(point::still_path(dir, band, *scale)).unwrap();
            }
        }
    }

    #[test]
    fn a_pack_without_pointing_stills_is_fine_and_a_complete_set_passes() {
        let (dir, manifest) = pack();
        let report = validate_with(dir.path(), &manifest, &mini());
        assert!(report.ok(), "{}", report.text());
        assert_eq!(report.point, None);
        assert!(!report.text().contains("stills"), "{}", report.text());
        // An empty folder is no set: told, not failed.
        std::fs::create_dir(dir.path().join(point::POINT_DIR)).unwrap();
        let report = validate_with(dir.path(), &manifest, &mini());
        assert!(report.ok(), "{}", report.text());
        assert!(
            mentions(
                &report.warnings,
                "point/ holds none of the stills point_01@1x.png to point_10@2x.png: she does not point"
            ),
            "{:?}",
            report.warnings
        );
        assert_eq!(report.point, None);

        write_point(dir.path(), &[Scale::X1, Scale::X2]);
        let report = validate_with(dir.path(), &manifest, &mini());
        assert!(report.ok(), "{}", report.text());
        assert!(!mentions(&report.warnings, "point"), "{:?}", report.warnings);
        let point = report.point.clone().unwrap();
        assert_eq!((point.stills, point.bytes), (10, 10 * 16 * 16 * 4));
        assert!(point.gap.is_some_and(|g| g < 2.0), "{point:?}");
        assert_eq!(report.gaze, None, "each set on its own");
        assert!(report.text().contains("point        10 stills"), "{}", report.text());
    }

    #[test]
    fn a_partial_or_wrong_pointing_set_is_a_problem() {
        let (dir, manifest) = pack();
        write_point(dir.path(), &[Scale::X1]);
        let report = validate_with(dir.path(), &manifest, &mini());
        assert!(!report.ok());
        assert_eq!(report.problems.len(), 10, "{:?}", report.problems);
        for band in 1..=point::BANDS {
            assert!(
                mentions(&report.problems, &format!("point_{band:02}@2x: ")),
                "{:?}",
                report.problems
            );
        }
        assert!(mentions(
            &report.problems,
            "is missing; a point set needs all 10 stills at 1x and 2x"
        ));
        assert!(!mentions(&report.problems, "@1x"), "{:?}", report.problems);

        // One still alone is a set that is not complete.
        let (dir, manifest) = pack();
        std::fs::create_dir(dir.path().join(point::POINT_DIR)).unwrap();
        calm_still(16)
            .save(point::still_path(dir.path(), 7, Scale::X1))
            .unwrap();
        let report = validate_with(dir.path(), &manifest, &mini());
        assert_eq!(
            report.problems.iter().filter(|p| p.contains("is missing")).count(),
            19,
            "{:?}",
            report.problems
        );

        // A wrong size, no alpha channel, a file that is not a picture.
        let (dir, manifest) = pack();
        write_point(dir.path(), &[Scale::X1, Scale::X2]);
        calm_still(16)
            .save(point::still_path(dir.path(), 10, Scale::X2))
            .unwrap();
        image::RgbImage::from_pixel(16, 16, image::Rgb([1, 2, 3]))
            .save(point::still_path(dir.path(), 1, Scale::X1))
            .unwrap();
        std::fs::write(point::still_path(dir.path(), 5, Scale::X2), b"not a png").unwrap();
        let report = validate_with(dir.path(), &manifest, &mini());
        for needle in [
            "point_10@2x: the still is 16x16, not 32x32",
            "point_01@1x: the still has no alpha channel",
            "point_05@2x: cannot be decoded",
        ] {
            assert!(mentions(&report.problems, needle), "{needle}: {:?}", report.problems);
        }
        assert_eq!(report.point.as_ref().map(|p| p.stills), Some(9));
    }

    #[test]
    fn a_pointing_still_may_differ_more_from_the_calm_frame_than_a_gaze_still() {
        // The calm frame with a block at its right changed: an arm that points.
        let mut moved = calm_still(16);
        for y in 4..12 {
            for x in 10..16 {
                moved.put_pixel(x, y, image::Rgba([250, 200, 150, 255]));
            }
        }
        let colour = |i: &image::RgbaImage| egui::ColorImage::from_rgba_unmultiplied([16, 16], i.as_raw());
        let d = mean_diff(&colour(&moved), &colour(&calm_still(16)));
        assert!(d > 5.0, "{d}");
        let (dir, manifest) = pack();
        write_gaze(dir.path(), &[Scale::X1, Scale::X2]);
        write_point(dir.path(), &[Scale::X1, Scale::X2]);
        moved.save(gaze::still_path(dir.path(), 2, Scale::X1)).unwrap();
        moved.save(point::still_path(dir.path(), 2, Scale::X1)).unwrap();
        // Between the two limits: told for the eyes, not for the hand.
        let limits = Limits {
            gaze_diff: d - 2.0,
            point_diff: d + 2.0,
            ..mini()
        };
        let report = validate_with(dir.path(), &manifest, &limits);
        assert!(report.ok(), "{}", report.text());
        assert!(
            mentions(
                &report.warnings,
                "gaze_2@1x: the still differs from the first frame of idle_calm"
            ) && mentions(&report.warnings, "with only the eyes moved"),
            "{:?}",
            report.warnings
        );
        assert!(!mentions(&report.warnings, "point_"), "{:?}", report.warnings);
        assert!(report.point.as_ref().unwrap().gap.is_some_and(|g| (g - d).abs() < 2.0));
        // Past the pointing limit it is told as well, and still not a problem.
        let tight = Limits {
            point_diff: d - 2.0,
            ..limits
        };
        let report = validate_with(dir.path(), &manifest, &tight);
        assert!(report.ok(), "{}", report.text());
        assert!(
            mentions(
                &report.warnings,
                "point_02@1x: the still differs from the first frame of idle_calm"
            ) && mentions(&report.warnings, "with only the arm and the eyes moved"),
            "{:?}",
            report.warnings
        );
        // The built-in limit of the hand is the looser one.
        let built_in = Limits::default();
        assert!(built_in.point_diff > built_in.gaze_diff);
    }

    #[test]
    fn a_static_picture_is_not_an_animation_and_a_picture_without_alpha_has_no_transparency() {
        let (dir, manifest) = pack();
        // A single opaque frame, as a lossless static WebP.
        let image = image::RgbaImage::from_pixel(16, 16, image::Rgba([10, 20, 30, 255]));
        let mut bytes = Vec::new();
        image::codecs::webp::WebPEncoder::new_lossless(&mut bytes)
            .encode(image.as_raw(), 16, 16, image::ExtendedColorType::Rgba8)
            .unwrap();
        std::fs::write(manifest.clip_path(dir.path(), ClipId::Sad, Scale::X1), bytes).unwrap();
        let report = validate_with(dir.path(), &manifest, &mini());
        assert!(
            mentions(&report.problems, "sad@1x: cannot be decoded"),
            "{:?}",
            report.problems
        );

        let opaque = egui::ColorImage::filled([4, 4], egui::Color32::from_rgb(1, 2, 3));
        assert!(!has_transparency(&opaque));
        let mut holed = opaque.clone();
        holed.pixels[5] = egui::Color32::TRANSPARENT;
        assert!(has_transparency(&holed));
        assert_eq!(mean_diff(&opaque, &opaque), 0.0);
        assert!(mean_diff(&opaque, &holed) > 0.0);
    }
}
