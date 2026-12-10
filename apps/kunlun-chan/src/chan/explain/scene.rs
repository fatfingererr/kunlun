//! The scenes of the explanations kept in the working folder: for each chat reply that was
//! explained, the steps that were played and the drawings while they are taken off the chart.
//!
//! A scene is one file, `explains/<reply time>.json`, so that explaining the reply again is playing
//! the file and costs no model turn, and so that clearing the drawings of an explanation (which does
//! not put them in the trash) loses nothing: the drawings wait in the scene until they are shown
//! again. At most [`KEEP`] scenes are kept, the oldest made go first. A file that cannot be read is
//! left alone and ignored, with a line in the log; a field it does not know is ignored and one it
//! lacks takes its default. The shape and look of a drawing are written in the form
//! [`drawings_file`](crate::chan::drawings_file) owns.
//!
//! The store is held by the state like the other files: it counts as changed from the first change,
//! and [`SceneStore::write`] puts the changed scenes on disk and deletes the ones that were dropped,
//! leaving a scene that could not be written marked as changed for the next time.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::{DrawRef, Mood, Planned, Role, Source, Step};
use crate::chan::drawings::Drawing;
use crate::chan::drawings_file::{
    drawing_in, drawing_out, shape_in, shape_out, style_in, style_out, FileDrawing, Shape, Style,
};
use crate::workspace::{WorkFile, Workspace};

/// The most scenes kept.
pub const KEEP: usize = 50;
/// The version of the file's format.
pub const VERSION: u32 = 1;

/// The explanation of one chat reply.
#[derive(Debug, Clone, PartialEq)]
pub struct Scene {
    /// When the reply was written to the chat file, in microseconds: the key of the scene
    pub reply_us: u64,
    /// When the scene was made, in microseconds
    pub made_us: u64,
    /// Where the steps came from
    pub source: Source,
    /// The steps, as they were checked
    pub steps: Vec<Step>,
    /// The drawings taken off the chart while they are hidden; empty while they are shown
    pub kept: Vec<Drawing>,
    /// The explanation was heard to the end at least once
    pub finished: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct FilePlanned {
    shape: Shape,
    style: Style,
    name: String,
    role: Role,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct FileStep {
    #[serde(default)]
    symbol: Option<String>,
    say: String,
    #[serde(default)]
    mood: Option<Mood>,
    #[serde(default)]
    draws: Vec<FilePlanned>,
    #[serde(default)]
    again: Vec<DrawRef>,
}

fn local() -> Source {
    Source::Local
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct FileScene {
    version: u32,
    reply_us: u64,
    #[serde(default)]
    made_us: u64,
    #[serde(default = "local")]
    source: Source,
    #[serde(default)]
    steps: Vec<FileStep>,
    #[serde(default)]
    kept: Vec<FileDrawing>,
    #[serde(default)]
    finished: bool,
}

fn planned_out(p: &Planned) -> FilePlanned {
    FilePlanned {
        shape: shape_out(&p.shape),
        style: style_out(&p.style, p.show_price),
        name: p.name.clone(),
        role: p.role,
    }
}

fn planned_in(f: &FilePlanned) -> Result<Planned, String> {
    let (style, show_price) = style_in(&f.style);
    Ok(Planned {
        shape: shape_in(&f.shape)?,
        style,
        show_price,
        name: f.name.clone(),
        role: f.role,
    })
}

impl Scene {
    /// The text of the scene's file, ending in a newline.
    pub fn to_text(&self) -> String {
        let doc = FileScene {
            version: VERSION,
            reply_us: self.reply_us,
            made_us: self.made_us,
            source: self.source,
            steps: self
                .steps
                .iter()
                .map(|s| FileStep {
                    symbol: s.symbol.clone(),
                    say: s.say.clone(),
                    mood: s.mood,
                    draws: s.draws.iter().map(planned_out).collect(),
                    again: s.again.clone(),
                })
                .collect(),
            kept: self.kept.iter().map(drawing_out).collect(),
            finished: self.finished,
        };
        let mut text = serde_json::to_string_pretty(&doc).unwrap_or_default();
        text.push('\n');
        text
    }

    /// The scene of a file's text; an error names what is wrong with the file.
    pub fn from_text(text: &str) -> Result<Scene, String> {
        let doc: FileScene = serde_json::from_str(text).map_err(|e| e.to_string())?;
        if doc.version != VERSION {
            return Err(format!("version {} is not {VERSION}", doc.version));
        }
        let steps = doc
            .steps
            .iter()
            .map(|s| {
                Ok(Step {
                    symbol: s.symbol.clone(),
                    say: s.say.clone(),
                    mood: s.mood,
                    draws: s.draws.iter().map(planned_in).collect::<Result<Vec<_>, String>>()?,
                    again: s.again.clone(),
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        let kept = doc.kept.iter().map(drawing_in).collect::<Result<Vec<_>, _>>()?;
        Ok(Scene {
            reply_us: doc.reply_us,
            made_us: doc.made_us,
            source: doc.source,
            steps,
            kept,
            finished: doc.finished,
        })
    }
}

/// The scenes of an account.
#[derive(Debug, Clone, Default)]
pub struct SceneStore {
    scenes: BTreeMap<u64, Scene>,
    dirty: BTreeSet<u64>,
    dropped: BTreeSet<u64>,
}

impl SceneStore {
    /// The scene of the reply written at `reply_us`.
    pub fn get(&self, reply_us: u64) -> Option<&Scene> {
        self.scenes.get(&reply_us)
    }

    /// How many scenes there are.
    pub fn len(&self) -> usize {
        self.scenes.len()
    }

    /// Whether there is no scene.
    pub fn is_empty(&self) -> bool {
        self.scenes.is_empty()
    }

    /// The reply times of the scenes, ascending.
    pub fn ids(&self) -> Vec<u64> {
        self.scenes.keys().copied().collect()
    }

    /// Keeps `scene`, in the place of one of the same reply; when there are more than [`KEEP`] the
    /// oldest made go.
    pub fn insert(&mut self, scene: Scene) {
        let id = scene.reply_us;
        self.dropped.remove(&id);
        self.dirty.insert(id);
        self.scenes.insert(id, scene);
        self.trim();
    }

    fn trim(&mut self) {
        while self.scenes.len() > KEEP {
            let Some(oldest) = self
                .scenes
                .values()
                .min_by_key(|s| (s.made_us, s.reply_us))
                .map(|s| s.reply_us)
            else {
                return;
            };
            self.drop_scene(oldest);
        }
    }

    fn drop_scene(&mut self, id: u64) -> bool {
        let existed = self.scenes.remove(&id).is_some();
        if existed {
            self.dirty.remove(&id);
            self.dropped.insert(id);
        }
        existed
    }

    /// Forgets the scene of a reply, and its file with it.
    pub fn remove(&mut self, reply_us: u64) -> bool {
        self.drop_scene(reply_us)
    }

    /// Keeps `kept` as the drawings of the scene that are off the chart; `false` when there is no
    /// such scene.
    pub fn set_kept(&mut self, reply_us: u64, kept: Vec<Drawing>) -> bool {
        match self.scenes.get_mut(&reply_us) {
            Some(scene) => {
                scene.kept = kept;
                self.dirty.insert(reply_us);
                true
            }
            None => false,
        }
    }

    /// Takes the drawings of the scene that are off the chart; none when there is no such scene or
    /// they are on the chart.
    pub fn take_kept(&mut self, reply_us: u64) -> Vec<Drawing> {
        match self.scenes.get_mut(&reply_us) {
            Some(scene) if !scene.kept.is_empty() => {
                self.dirty.insert(reply_us);
                std::mem::take(&mut scene.kept)
            }
            _ => Vec::new(),
        }
    }

    /// Notes that the explanation of a reply was heard to the end; `false` when there is no such
    /// scene.
    pub fn set_finished(&mut self, reply_us: u64) -> bool {
        match self.scenes.get_mut(&reply_us) {
            Some(scene) => {
                if !scene.finished {
                    scene.finished = true;
                    self.dirty.insert(reply_us);
                }
                true
            }
            None => false,
        }
    }

    /// What was said in each explanation heard to the end: the sentences of its steps, joined.
    pub fn told(&self) -> Vec<String> {
        self.scenes
            .values()
            .filter(|s| s.finished)
            .map(|s| {
                s.steps
                    .iter()
                    .map(|step| step.say.as_str())
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .collect()
    }

    /// Whether anything is not on disk.
    pub fn is_dirty(&self) -> bool {
        !self.dirty.is_empty() || !self.dropped.is_empty()
    }

    /// Writes the scenes that changed and deletes the files of the ones that went; one that could
    /// not be written or deleted stays marked for the next time.
    pub fn write(&mut self, ws: &Workspace) {
        for id in self.dirty.clone() {
            let Some(scene) = self.scenes.get(&id) else {
                self.dirty.remove(&id);
                continue;
            };
            match ws.write(WorkFile::Explain(id), &scene.to_text()) {
                Ok(()) => {
                    self.dirty.remove(&id);
                }
                Err(e) => tracing::warn!("chan.explain: scene.save.failed reply_us={id} err=\"{e}\""),
            }
        }
        for id in self.dropped.clone() {
            match ws.remove(WorkFile::Explain(id)) {
                Ok(()) => {
                    self.dropped.remove(&id);
                }
                Err(e) => tracing::warn!("chan.explain: scene.remove.failed reply_us={id} err=\"{e}\""),
            }
        }
    }

    /// The scenes of a working folder. A file that cannot be read, or that is not the scene of its
    /// name, is ignored and stays where it is; of more than [`KEEP`] scenes the oldest made are
    /// dropped, their files with them at the next write.
    pub fn load(ws: &Workspace) -> SceneStore {
        let mut store = SceneStore::default();
        let ids = ws.explain_ids().unwrap_or_else(|e| {
            tracing::warn!("chan.explain: scene.list.failed err=\"{e}\"");
            Vec::new()
        });
        for id in ids {
            let text = match ws.read(WorkFile::Explain(id)) {
                Ok(Some(text)) => text,
                Ok(None) => continue,
                Err(e) => {
                    tracing::warn!("chan.explain: scene.unreadable reply_us={id} err=\"{e}\"");
                    continue;
                }
            };
            match Scene::from_text(&text) {
                Ok(scene) if scene.reply_us == id => {
                    store.scenes.insert(id, scene);
                }
                Ok(_) => tracing::warn!("chan.explain: scene.invalid reply_us={id} err=\"another reply's scene\""),
                Err(e) => tracing::warn!("chan.explain: scene.invalid reply_us={id} err=\"{e}\""),
            }
        }
        store.trim();
        store
    }
}

#[cfg(test)]
mod tests {
    use kunlun_trading_app::model::chart_objects::{Anchor, ArrowDir, Geometry};

    use super::*;
    use crate::chan::drawings::{Applied, DrawingStore, GroupedDrawing};

    fn price(text: &str) -> kunlun_client::Price {
        text.parse().unwrap()
    }

    fn steps() -> Vec<Step> {
        let at = Anchor {
            time_us: 7,
            price: price("12.30"),
        };
        vec![
            Step {
                symbol: Some("600036".into()),
                say: "先说结论。".into(),
                mood: Some(Mood::Thinking),
                draws: vec![
                    Planned::level(price("34.07"), "今日POC", Role::Neutral),
                    Planned::zone((price("33.80"), price("34.21")), (1, 9), "价值区", Role::Support),
                ],
                again: Vec::new(),
            },
            Step {
                symbol: Some("600036".into()),
                say: "再说一次。".into(),
                mood: None,
                draws: vec![Planned::arrow(at, ArrowDir::Up, "踩稳", Role::Resist)],
                again: vec![DrawRef { step: 0, draw: 1 }],
            },
            Step::plain("没有商品的一句。"),
        ]
    }

    fn drawings() -> Vec<Drawing> {
        let mut store = DrawingStore::default();
        store.reset(true);
        let item = |symbol: &str, name: &str| GroupedDrawing {
            symbol: symbol.into(),
            shape: Geometry::HLine { price: price("10.00") },
            style: steps()[0].draws[0].style,
            show_price: true,
            name: name.into(),
        };
        for (symbol, name) in [("600036", "甲"), ("600887", "乙")] {
            assert!(matches!(
                store.create_in_group(77, item(symbol, name), 5),
                Ok(Applied::Created { .. })
            ));
        }
        store.take_group(77)
    }

    fn scene(reply_us: u64, made_us: u64) -> Scene {
        Scene {
            reply_us,
            made_us,
            source: Source::Ai,
            steps: steps(),
            kept: Vec::new(),
            finished: false,
        }
    }

    #[test]
    fn what_was_told_is_what_the_explanations_heard_to_the_end_said_and_it_is_kept_in_the_file() {
        let mut store = SceneStore::default();
        store.insert(scene(1, 1));
        store.insert(scene(2, 2));
        assert!(store.told().is_empty(), "nothing was heard to the end");
        assert!(store.set_finished(2));
        assert!(!store.set_finished(99), "no such scene");
        let told = store.told();
        assert_eq!(told.len(), 1);
        assert!(told[0].contains(&steps()[0].say));
        assert!(store.is_dirty());
        // It is part of the scene's file, and an old file without it reads as not heard.
        let text = store.get(2).unwrap().to_text();
        assert!(text.contains("\"finished\": true"));
        assert!(Scene::from_text(&text).unwrap().finished);
        let old = text.replace("\"finished\": true", "\"unknown\": 1");
        assert!(!Scene::from_text(&old).unwrap().finished);
    }

    #[test]
    fn a_scene_reads_back_as_it_was_written_with_its_drawings_and_the_group_they_belong_to() {
        let mut scene = scene(1_700_000_000_000_000, 5);
        scene.kept = drawings();
        assert_eq!(scene.kept.len(), 2);
        assert!(scene.kept.iter().all(|d| d.group == Some(77)));
        let text = scene.to_text();
        assert!(text.ends_with("}\n") && text.contains("\"kind\": \"hline\"") && text.contains("\"group\": 77"));
        let back = Scene::from_text(&text).unwrap();
        assert_eq!(back, scene);
        assert_eq!(back.to_text(), text, "written again, nothing changes");
    }

    #[test]
    fn a_field_the_file_lacks_takes_its_default_and_one_it_does_not_know_is_ignored() {
        let text = r#"{ "version": 1, "reply_us": 9, "later": [1], "steps": [ { "say": "一句", "extra": 1 } ] }"#;
        let scene = Scene::from_text(text).unwrap();
        assert_eq!((scene.reply_us, scene.made_us, scene.source), (9, 0, Source::Local));
        assert_eq!(scene.steps, [Step::plain("一句")]);
        assert!(scene.kept.is_empty());
    }

    #[test]
    fn a_file_that_cannot_be_trusted_is_refused() {
        assert!(Scene::from_text("garbage").is_err());
        assert!(Scene::from_text(r#"{"version": 2, "reply_us": 1}"#)
            .unwrap_err()
            .contains("version 2"));
        assert!(Scene::from_text(r#"{"version": 1}"#).is_err(), "no reply time");
        let bad_price = r#"{"version": 1, "reply_us": 1, "steps": [{"say": "x", "draws": [
            {"shape": {"kind": "hline", "price": "abc"}, "style": {}, "name": "n", "role": "neutral"}]}]}"#;
        assert!(Scene::from_text(bad_price).is_err());
    }

    #[test]
    fn at_most_fifty_scenes_are_kept_and_the_oldest_made_go_and_their_files_with_them() {
        let root = tempfile::tempdir().unwrap();
        let ws = Workspace::open(root.path(), "A1").unwrap();
        let mut store = SceneStore::default();
        for n in 0..KEEP as u64 {
            store.insert(scene(1_000 + n, 100 + n));
        }
        store.write(&ws);
        assert!(!store.is_dirty());
        assert_eq!(ws.explain_ids().unwrap().len(), KEEP);
        // A newer scene of an older reply pushes out the oldest made, not the oldest reply.
        store.insert(scene(5, 1_000));
        assert_eq!(store.len(), KEEP);
        assert!(store.get(1_000).is_none() && store.get(5).is_some());
        assert!(store.is_dirty());
        store.write(&ws);
        let ids = ws.explain_ids().unwrap();
        assert_eq!(ids.len(), KEEP);
        assert!(ids.contains(&5) && !ids.contains(&1_000));
        // Replacing a scene is not adding one.
        store.insert(scene(5, 2_000));
        assert_eq!(store.len(), KEEP);
    }

    #[test]
    fn the_drawings_taken_off_the_chart_wait_in_the_scene_until_they_are_taken_back() {
        let mut store = SceneStore::default();
        assert!(!store.set_kept(3, drawings()), "no scene of that reply");
        assert!(store.take_kept(3).is_empty());
        store.insert(scene(3, 1));
        assert!(store.set_kept(3, drawings()));
        assert_eq!(store.get(3).unwrap().kept.len(), 2);
        assert_eq!(store.take_kept(3).len(), 2);
        assert!(store.get(3).unwrap().kept.is_empty());
        assert!(store.take_kept(3).is_empty(), "taken once");
        assert!(store.remove(3) && !store.remove(3));
    }

    #[test]
    fn the_scenes_are_written_when_changed_read_back_and_a_broken_file_is_ignored_where_it_lies() {
        let root = tempfile::tempdir().unwrap();
        let ws = Workspace::open(root.path(), "A1").unwrap();
        let mut store = SceneStore::default();
        assert!(!store.is_dirty());
        store.insert(scene(30, 1));
        store.insert(scene(10, 2));
        store.set_kept(10, drawings());
        assert!(store.is_dirty());
        store.write(&ws);
        assert!(!store.is_dirty());
        ws.write(WorkFile::Explain(20), "not json").unwrap();
        ws.write(WorkFile::Explain(40), &scene(41, 1).to_text()).unwrap();
        let loaded = SceneStore::load(&ws);
        assert_eq!(loaded.ids(), [10, 30]);
        assert_eq!(loaded.get(10).unwrap().kept.len(), 2);
        assert_eq!(
            std::fs::read_to_string(ws.path(WorkFile::Explain(20))).unwrap(),
            "not json"
        );
        assert!(!loaded.is_dirty(), "what was read is on disk");
        // Removing a scene takes its file at the next write.
        store.remove(30);
        assert!(store.is_dirty());
        store.write(&ws);
        assert!(!ws.path(WorkFile::Explain(30)).exists());
        assert!(!store.is_dirty());
    }

    #[test]
    fn more_files_than_are_kept_are_trimmed_when_read_and_deleted_at_the_next_write() {
        let root = tempfile::tempdir().unwrap();
        let ws = Workspace::open(root.path(), "A1").unwrap();
        for n in 0..(KEEP as u64 + 3) {
            ws.write(WorkFile::Explain(100 + n), &scene(100 + n, n).to_text())
                .unwrap();
        }
        let mut loaded = SceneStore::load(&ws);
        assert_eq!(loaded.len(), KEEP);
        assert!(loaded.get(100).is_none() && loaded.get(102).is_none() && loaded.get(103).is_some());
        assert!(loaded.is_dirty());
        loaded.write(&ws);
        assert_eq!(ws.explain_ids().unwrap().len(), KEEP);
    }

    #[test]
    fn a_scene_written_again_replaces_the_file_and_an_empty_store_is_empty() {
        let root = tempfile::tempdir().unwrap();
        let ws = Workspace::open(root.path(), "A1").unwrap();
        let mut store = SceneStore::default();
        store.insert(scene(8, 1));
        store.write(&ws);
        store.set_kept(8, drawings());
        store.write(&ws);
        let back = SceneStore::load(&ws);
        assert_eq!(back.get(8).unwrap().kept.len(), 2);
        let empty = SceneStore::default();
        assert!(empty.is_empty() && empty.ids().is_empty());
    }
}
