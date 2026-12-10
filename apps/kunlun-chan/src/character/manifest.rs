//! The data of a character pack: `character.toml`, read from the pack's folder.
//!
//! ```toml
//! id = "kunlun-chan"
//! display_name = "昆仑酱"
//!
//! [clips.idle_calm]
//! kind = "loop"       # or "once": plays one time, then fades back to the base clip
//! file = "idle_calm"  # clips/<file>@1x.webp and clips/<file>@2x.webp
//!
//! [playback]
//! fade_ms = 200
//!
//! [deltas.profit_exit]
//! r_cap = 3.0
//!
//! [drift]
//! calm_rate = 0.01
//! ```
//!
//! Every key is optional; what is missing keeps the value built into the program, and a file that
//! cannot be read at all gives the built-in values as a whole.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use super::loader::Scale;
use super::params::{DayStartCfg, Deltas, DeltasFile, DriftCfg};

/// Name of the data file inside the pack's folder.
pub const FILE: &str = "character.toml";
/// Folder of the clips inside the pack's folder.
pub const CLIPS_DIR: &str = "clips";

/// One of the character's animations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ClipId {
    IdleCalm,
    IdleTense,
    Thinking,
    Talking,
    Frustrated,
    Happy,
    Excited,
    Sad,
    Surprised,
}

impl ClipId {
    /// Every clip, in the order the manifest lists them.
    pub const ALL: [ClipId; 9] = [
        ClipId::IdleCalm,
        ClipId::IdleTense,
        ClipId::Thinking,
        ClipId::Talking,
        ClipId::Frustrated,
        ClipId::Happy,
        ClipId::Excited,
        ClipId::Sad,
        ClipId::Surprised,
    ];

    /// The name used in the manifest and in file names.
    pub fn name(self) -> &'static str {
        match self {
            ClipId::IdleCalm => "idle_calm",
            ClipId::IdleTense => "idle_tense",
            ClipId::Thinking => "thinking",
            ClipId::Talking => "talking",
            ClipId::Frustrated => "frustrated",
            ClipId::Happy => "happy",
            ClipId::Excited => "excited",
            ClipId::Sad => "sad",
            ClipId::Surprised => "surprised",
        }
    }

    /// The clip named `name`.
    pub fn from_name(name: &str) -> Option<ClipId> {
        ClipId::ALL.into_iter().find(|c| c.name() == name)
    }

    /// Whether the clip plays once unless the manifest says otherwise.
    pub fn default_kind(self) -> ClipKind {
        match self {
            ClipId::Happy | ClipId::Excited | ClipId::Sad | ClipId::Surprised => ClipKind::Once,
            _ => ClipKind::Loop,
        }
    }
}

/// How a clip plays.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ClipKind {
    /// Round and round
    Loop,
    /// One time, then the base clip
    Once,
}

/// A clip of the pack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipSpec {
    /// How it plays
    pub kind: ClipKind,
    /// File stem below `clips/`
    pub file: String,
}

/// How the clips are played and kept in memory.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(default)]
pub struct PlaybackCfg {
    /// Length of the cross-fade between two clips, in milliseconds
    pub fade_ms: u32,
    /// Timer jitter a frame boundary tolerates, in milliseconds
    pub tolerance_ms: u32,
    /// Clips kept decoded at 1x, `idle_calm` and the one playing not counted
    pub resident_1x: usize,
    /// The same at 2x
    pub resident_2x: usize,
    /// The 2x files are used from this `pixels_per_point`
    pub scale_2x_from_ppp: f32,
}

impl Default for PlaybackCfg {
    fn default() -> Self {
        PlaybackCfg {
            fade_ms: 200,
            tolerance_ms: 4,
            resident_1x: 9,
            resident_2x: 2,
            scale_2x_from_ppp: 1.5,
        }
    }
}

/// What the emotion rules compare against.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(default)]
pub struct EmotionCfg {
    /// Calm below this shows the frustrated clip
    pub frustrated_below: f32,
    /// A holding floating below minus this many R is tense
    pub tense_loss_r: f64,
    /// A holding within this fraction of its risk above its reference level is tense
    pub tense_stop_fraction: f64,
}

impl Default for EmotionCfg {
    fn default() -> Self {
        EmotionCfg {
            frustrated_below: 30.0,
            tense_loss_r: 1.0,
            tense_stop_fraction: 0.3333,
        }
    }
}

/// What `character.toml` holds, as the program uses it.
#[derive(Debug, Clone, PartialEq)]
pub struct Manifest {
    /// Identifier of the character
    pub id: String,
    /// The name on the name plate
    pub display_name: String,
    /// The clips by id
    pub clips: BTreeMap<ClipId, ClipSpec>,
    /// Playback and memory
    pub playback: PlaybackCfg,
    /// What each event does to the parameters, how they drift, how a day starts
    pub deltas: Deltas,
    /// The emotion thresholds
    pub emotion: EmotionCfg,
}

impl Default for Manifest {
    fn default() -> Self {
        Manifest {
            id: "kunlun-chan".to_string(),
            display_name: "昆仑酱".to_string(),
            clips: ClipId::ALL
                .into_iter()
                .map(|c| {
                    (
                        c,
                        ClipSpec {
                            kind: c.default_kind(),
                            file: c.name().to_string(),
                        },
                    )
                })
                .collect(),
            playback: PlaybackCfg::default(),
            deltas: Deltas::default(),
            emotion: EmotionCfg::default(),
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ClipFile {
    kind: Option<ClipKind>,
    file: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ManifestFile {
    id: Option<String>,
    display_name: Option<String>,
    clips: BTreeMap<String, ClipFile>,
    playback: PlaybackCfg,
    deltas: DeltasFile,
    drift: DriftCfg,
    day_start: DayStartCfg,
    emotion: EmotionCfg,
}

impl Manifest {
    /// The manifest of the text `text`; the reason when it cannot be read.
    pub fn from_toml(text: &str) -> Result<Manifest, String> {
        let file: ManifestFile = toml::from_str(text).map_err(|e| e.message().replace('"', "'"))?;
        let mut manifest = Manifest::default();
        if let Some(id) = file.id.filter(|s| !s.trim().is_empty()) {
            manifest.id = id;
        }
        if let Some(name) = file.display_name.filter(|s| !s.trim().is_empty()) {
            manifest.display_name = name;
        }
        for (name, clip) in file.clips {
            let Some(id) = ClipId::from_name(&name) else {
                continue;
            };
            let spec = manifest.clips.entry(id).or_insert_with(|| ClipSpec {
                kind: id.default_kind(),
                file: id.name().to_string(),
            });
            if let Some(kind) = clip.kind {
                spec.kind = kind;
            }
            if let Some(f) = clip.file.filter(|f| !f.trim().is_empty()) {
                spec.file = f;
            }
        }
        manifest.playback = file.playback;
        manifest.deltas = file.deltas.resolve(file.drift, file.day_start);
        manifest.emotion = file.emotion;
        Ok(manifest)
    }

    /// Reads `character.toml` from `dir`: the built-in values without a file, and with a note for
    /// the log when the file cannot be read.
    pub fn load(dir: &Path) -> (Manifest, Option<String>) {
        let path = dir.join(FILE);
        match std::fs::read_to_string(&path) {
            Ok(text) => match Manifest::from_toml(&text) {
                Ok(m) => (m, None),
                Err(e) => (
                    Manifest::default(),
                    Some(format!("path=\"{}\" err=\"{e}\"", path.display())),
                ),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (Manifest::default(), None),
            Err(e) => (
                Manifest::default(),
                Some(format!("path=\"{}\" err=\"{e}\"", path.display())),
            ),
        }
    }

    /// Whether `clip` plays once.
    pub fn is_once(&self, clip: ClipId) -> bool {
        self.clips.get(&clip).map_or(clip.default_kind(), |s| s.kind) == ClipKind::Once
    }

    /// Every clip that plays once.
    pub fn once_clips(&self) -> std::collections::BTreeSet<ClipId> {
        ClipId::ALL.into_iter().filter(|c| self.is_once(*c)).collect()
    }

    /// The file of `clip` at `scale` inside the pack folder `dir`.
    pub fn clip_path(&self, dir: &Path, clip: ClipId, scale: Scale) -> PathBuf {
        let stem = self.clips.get(&clip).map_or(clip.name(), |s| s.file.as_str());
        dir.join(CLIPS_DIR).join(format!("{stem}@{}.webp", scale.tag()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_or_partial_manifest_keeps_the_built_in_values() {
        let built_in = Manifest::default();
        assert_eq!(Manifest::from_toml("").unwrap(), built_in);
        let m = Manifest::from_toml(
            "display_name = \"X\"\n[clips.happy]\nkind = \"loop\"\n[playback]\nfade_ms = 300\n[emotion]\ntense_loss_r = 2.0\n",
        )
        .unwrap();
        assert_eq!(m.display_name, "X");
        assert_eq!(m.id, built_in.id);
        assert!(!m.is_once(ClipId::Happy));
        assert!(m.is_once(ClipId::Sad));
        assert_eq!(m.playback.fade_ms, 300);
        assert_eq!(m.playback.tolerance_ms, 4);
        assert_eq!(m.emotion.tense_loss_r, 2.0);
        assert_eq!(m.emotion.frustrated_below, 30.0);
        assert_eq!(m.deltas, built_in.deltas);
    }

    #[test]
    fn a_broken_manifest_gives_the_built_in_values_and_a_note() {
        let dir = tempfile::tempdir().unwrap();
        let (m, note) = Manifest::load(dir.path());
        assert_eq!((m, note), (Manifest::default(), None));
        std::fs::write(dir.path().join(FILE), "[playback]\nfade_ms = \"slow\"\n").unwrap();
        let (m, note) = Manifest::load(dir.path());
        assert_eq!(m, Manifest::default());
        assert!(note.is_some());
    }

    #[test]
    fn clip_paths_follow_the_manifest_and_the_scale() {
        let m = Manifest::from_toml("[clips.happy]\nfile = \"joy\"\n").unwrap();
        let dir = Path::new("pack");
        assert_eq!(
            m.clip_path(dir, ClipId::Happy, Scale::X2),
            Path::new("pack").join("clips").join("joy@2x.webp")
        );
        assert_eq!(
            m.clip_path(dir, ClipId::Sad, Scale::X1),
            Path::new("pack").join("clips").join("sad@1x.webp")
        );
    }

    #[test]
    fn the_committed_character_toml_is_the_built_in_manifest() {
        let text = include_str!("../../characters/kunlun-chan/character.toml");
        assert_eq!(Manifest::from_toml(text).unwrap(), Manifest::default());
    }
}
