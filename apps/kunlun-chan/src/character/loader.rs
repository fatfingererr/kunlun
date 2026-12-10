//! Getting the clips into memory: decoding on a background thread, the textures a clip becomes,
//! and the cache that keeps a few of them.
//!
//! Decoding is the costly part (an animated WebP frame takes milliseconds), so it never runs on
//! the window's thread. The thread sends back whole clips; the window uploads one clip per frame
//! and keeps only the textures, so a clip costs `width x height x 4 x frames` bytes of memory and
//! that is what [`ClipCache::bytes`] counts.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::mpsc;

use egui::ColorImage;
use image::codecs::webp::WebPDecoder;
use image::AnimationDecoder;

use super::manifest::{ClipId, PlaybackCfg};
use super::timeline::Timeline;

/// Which files of a clip are used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scale {
    /// The 1x files
    X1,
    /// The 2x files, for screens that draw more than one pixel per point
    X2,
}

impl Scale {
    /// The suffix of the file names.
    pub fn tag(self) -> &'static str {
        match self {
            Scale::X1 => "1x",
            Scale::X2 => "2x",
        }
    }
}

/// The files to use at `pixels_per_point`: 2x from the configured ratio on, but only when
/// `has_2x` says the 2x files are there; otherwise 1x.
pub fn pick_scale(pixels_per_point: f32, cfg: &PlaybackCfg, has_2x: impl FnOnce() -> bool) -> Scale {
    if pixels_per_point >= cfg.scale_2x_from_ppp && has_2x() {
        Scale::X2
    } else {
        Scale::X1
    }
}

/// How many clips beyond `idle_calm` and the one playing stay resident at `scale`.
pub fn resident_cap(scale: Scale, cfg: &PlaybackCfg) -> usize {
    match scale {
        Scale::X1 => cfg.resident_1x,
        Scale::X2 => cfg.resident_2x,
    }
}

/// A decoded clip: its frames with their delays.
pub struct Decoded {
    pub clip: ClipId,
    /// The frames and each one's delay in milliseconds
    pub frames: Vec<(ColorImage, u32)>,
    /// What the frames take as textures
    pub bytes: usize,
}

/// A decoded clip as a pack of textures.
pub struct Resident<T> {
    pub frames: Vec<T>,
    pub timeline: Timeline,
    /// What the textures take
    pub bytes: usize,
}

/// Where a clip's frames are uploaded to.
pub trait Uploader {
    type Tex: Clone;
    /// Makes a texture of `image`.
    fn upload(&mut self, name: &str, image: ColorImage) -> Self::Tex;
}

/// Uploads a decoded clip frame by frame. The pictures are dropped as they go.
pub fn resident_of<U: Uploader>(d: Decoded, uploader: &mut U, once: bool, tolerance_ms: u32) -> Resident<U::Tex> {
    let name = d.clip.name();
    let mut frames = Vec::with_capacity(d.frames.len());
    let mut delays = Vec::with_capacity(d.frames.len());
    for (i, (image, ms)) in d.frames.into_iter().enumerate() {
        frames.push(uploader.upload(&format!("kunlun_chan_{name}#{i}"), image));
        delays.push(ms);
    }
    Resident {
        frames,
        timeline: Timeline::with_tolerance(delays, once, tolerance_ms),
        bytes: d.bytes,
    }
}

/// Decodes the animated WebP at `path`, frame by frame.
pub fn decode_file(clip: ClipId, path: &Path) -> Result<Decoded, String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    let decoder = WebPDecoder::new(BufReader::new(file)).map_err(|e| e.to_string())?;
    let mut frames = Vec::new();
    let mut bytes = 0usize;
    for frame in decoder.into_frames() {
        let frame = frame.map_err(|e| e.to_string())?;
        let (numer, denom) = frame.delay().numer_denom_ms();
        let ms = (numer + denom / 2).checked_div(denom).unwrap_or(0);
        let buffer = frame.into_buffer();
        let size = [
            usize::try_from(buffer.width()).map_err(|e| e.to_string())?,
            usize::try_from(buffer.height()).map_err(|e| e.to_string())?,
        ];
        bytes += size[0] * size[1] * 4;
        frames.push((ColorImage::from_rgba_unmultiplied(size, buffer.as_raw()), ms));
    }
    if frames.is_empty() {
        return Err("no frames".to_string());
    }
    Ok(Decoded { clip, frames, bytes })
}

/// The answer to a request: the clip, or the clip's id with the reason it failed.
pub type Loaded = Result<Decoded, (ClipId, String)>;

/// Decodes clips one at a time on a thread of its own and wakes the window after each.
pub struct ClipLoader {
    tx: mpsc::Sender<(ClipId, PathBuf)>,
    rx: mpsc::Receiver<Loaded>,
    pending: usize,
}

impl ClipLoader {
    /// A loader whose thread calls `waker` after every clip it finished or failed.
    pub fn new(waker: impl Fn() + Send + 'static) -> Self {
        let (tx, jobs) = mpsc::channel::<(ClipId, PathBuf)>();
        let (done, rx) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("kunlun-chan-clips".to_string())
            .spawn(move || {
                for (clip, path) in jobs {
                    let result = decode_file(clip, &path).map_err(|e| (clip, format!("{e} ({})", path.display())));
                    if done.send(result).is_err() {
                        break;
                    }
                    waker();
                }
            });
        if let Err(e) = spawned {
            tracing::warn!("chan.character: loader.thread.failed err=\"{e}\"");
        }
        ClipLoader { tx, rx, pending: 0 }
    }

    /// Asks for the clip in the file `path`.
    pub fn request(&mut self, clip: ClipId, path: PathBuf) {
        if self.tx.send((clip, path)).is_ok() {
            self.pending += 1;
        }
    }

    /// The next answer, when there is one.
    pub fn try_recv(&mut self) -> Option<Loaded> {
        let out = self.rx.try_recv().ok()?;
        self.pending = self.pending.saturating_sub(1);
        Some(out)
    }

    /// Requests that are not answered yet.
    pub fn pending(&self) -> usize {
        self.pending
    }
}

/// The clips in memory: the ones the window keeps ready, the least recently used of the others
/// going first when there are more than the cap allows.
pub struct ClipCache<T> {
    resident: BTreeMap<ClipId, Resident<T>>,
    /// Least recently used first
    lru: VecDeque<ClipId>,
    pinned: BTreeSet<ClipId>,
    bytes: usize,
}

impl<T> Default for ClipCache<T> {
    fn default() -> Self {
        ClipCache {
            resident: BTreeMap::new(),
            lru: VecDeque::new(),
            pinned: BTreeSet::new(),
            bytes: 0,
        }
    }
}

impl<T> ClipCache<T> {
    /// Clips that are never sent away: `idle_calm` and what is on screen.
    pub fn set_pinned(&mut self, pinned: impl IntoIterator<Item = ClipId>) {
        self.pinned = pinned.into_iter().collect();
    }

    /// Keeps `r` as `clip`. When more than `cap` clips that are not pinned are resident, the least
    /// recently used of them go; the clips sent away are returned.
    pub fn insert(&mut self, clip: ClipId, r: Resident<T>, cap: usize) -> Vec<ClipId> {
        if let Some(old) = self.resident.insert(clip, r) {
            self.bytes -= old.bytes;
        }
        self.bytes += self.resident[&clip].bytes;
        self.touch(clip);
        self.trim(cap)
    }

    /// Sends the least recently used clips that are not pinned away until at most `cap` of them
    /// remain; returns them.
    pub fn trim(&mut self, cap: usize) -> Vec<ClipId> {
        let mut gone = Vec::new();
        while self.resident.keys().filter(|c| !self.pinned.contains(c)).count() > cap {
            let Some(victim) = self.lru.iter().copied().find(|c| !self.pinned.contains(c)) else {
                break;
            };
            self.lru.retain(|c| *c != victim);
            if let Some(old) = self.resident.remove(&victim) {
                self.bytes -= old.bytes;
            }
            gone.push(victim);
        }
        gone
    }

    /// Marks `clip` as just used.
    pub fn touch(&mut self, clip: ClipId) {
        if self.resident.contains_key(&clip) {
            self.lru.retain(|c| *c != clip);
            self.lru.push_back(clip);
        }
    }

    /// The clip, when it is resident.
    pub fn get(&self, clip: ClipId) -> Option<&Resident<T>> {
        self.resident.get(&clip)
    }

    /// Whether the clip is resident.
    pub fn contains(&self, clip: ClipId) -> bool {
        self.resident.contains_key(&clip)
    }

    /// Number of resident clips.
    pub fn len(&self) -> usize {
        self.resident.len()
    }

    /// Whether no clip is resident.
    pub fn is_empty(&self) -> bool {
        self.resident.is_empty()
    }

    /// What the resident textures take, in bytes.
    pub fn bytes(&self) -> usize {
        self.bytes
    }
}

/// Counts what it is given and keeps nothing; for measuring a clip set without a window.
#[derive(Default)]
pub struct CountingUploader {
    pub frames: usize,
}

impl Uploader for CountingUploader {
    type Tex = ();

    fn upload(&mut self, _name: &str, _image: ColorImage) {
        self.frames += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures")
            .join(name)
    }

    fn resident(bytes: usize) -> Resident<()> {
        Resident {
            frames: vec![],
            timeline: Timeline::new(vec![80], false),
            bytes,
        }
    }

    #[test]
    fn a_fixture_clip_decodes_with_its_delays_and_alpha() {
        let d = decode_file(ClipId::IdleCalm, &fixture("mini_loop.webp")).unwrap();
        let delays: Vec<u32> = d.frames.iter().map(|(_, ms)| *ms).collect();
        assert_eq!(delays, [80, 160, 80]);
        assert!(d.frames.iter().all(|(i, _)| i.size == [16, 16]));
        assert_eq!(d.bytes, 3 * 16 * 16 * 4);
        let pixels = &d.frames[0].0.pixels;
        assert!(pixels.iter().any(|p| p.a() == 0), "transparent pixels");
        assert!(pixels.iter().any(|p| p.a() == 255), "opaque pixels");
        assert!(
            pixels.iter().any(|p| p.a() != 0 && p.a() != 255),
            "partly transparent pixels"
        );
        let once = decode_file(ClipId::Happy, &fixture("mini_once.webp")).unwrap();
        assert_eq!(once.frames.len(), 2);
        assert!(decode_file(ClipId::Sad, &fixture("missing.webp")).is_err());
    }

    #[test]
    fn the_loader_decodes_on_its_thread_and_reports_failures() {
        let woken = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let w = woken.clone();
        let mut loader = ClipLoader::new(move || {
            w.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        });
        loader.request(ClipId::IdleCalm, fixture("mini_loop.webp"));
        loader.request(ClipId::Sad, fixture("missing.webp"));
        assert_eq!(loader.pending(), 2);
        let mut got = Vec::new();
        let started = std::time::Instant::now();
        while got.len() < 2 && started.elapsed().as_secs() < 10 {
            match loader.try_recv() {
                Some(r) => got.push(r),
                None => std::thread::sleep(std::time::Duration::from_millis(5)),
            }
        }
        assert_eq!(got.len(), 2);
        assert!(matches!(&got[0], Ok(d) if d.clip == ClipId::IdleCalm));
        assert!(matches!(&got[1], Err((ClipId::Sad, e)) if e.contains("missing.webp")));
        assert_eq!(loader.pending(), 0);
        assert_eq!(woken.load(std::sync::atomic::Ordering::SeqCst), 2);
    }

    #[test]
    fn clip_cache_counts_width_times_height_times_four_per_frame() {
        let d = decode_file(ClipId::IdleCalm, &fixture("mini_loop.webp")).unwrap();
        let mut up = CountingUploader::default();
        let r = resident_of(d, &mut up, false, 4);
        assert_eq!(up.frames, 3);
        assert_eq!(r.bytes, 16 * 16 * 4 * 3);
        assert_eq!(r.timeline.frames(), 3);
        let mut cache = ClipCache::default();
        cache.insert(ClipId::IdleCalm, r, 4);
        assert_eq!(cache.bytes(), 3072);
        let d = decode_file(ClipId::Happy, &fixture("mini_once.webp")).unwrap();
        let once = resident_of(d, &mut up, true, 4);
        assert_eq!(once.bytes, 2 * 16 * 16 * 4);
        cache.insert(ClipId::Happy, once, 4);
        assert_eq!(cache.bytes(), 3072 + 2048);
        // Replacing a clip does not count it twice; a clip sent away is taken off the sum.
        cache.insert(ClipId::Happy, resident(100), 4);
        assert_eq!(cache.bytes(), 3072 + 100);
        cache.set_pinned([]);
        assert_eq!(cache.trim(1), vec![ClipId::IdleCalm]);
        assert_eq!(cache.bytes(), 100);
    }

    #[test]
    fn clip_cache_evicts_the_least_recent_unpinned_clip_over_the_cap() {
        let mut cache = ClipCache::default();
        cache.set_pinned([ClipId::IdleCalm]);
        assert!(cache.insert(ClipId::IdleCalm, resident(10), 2).is_empty());
        assert!(cache.insert(ClipId::Sad, resident(20), 2).is_empty());
        assert!(cache.insert(ClipId::Happy, resident(30), 2).is_empty());
        assert_eq!(cache.bytes(), 60);
        // Using Sad makes Happy the least recent.
        cache.touch(ClipId::Sad);
        assert_eq!(cache.insert(ClipId::Excited, resident(40), 2), vec![ClipId::Happy]);
        assert_eq!(cache.bytes(), 70);
        assert!(!cache.contains(ClipId::Happy));
        assert!(cache.contains(ClipId::Sad) && cache.contains(ClipId::Excited));
        // The cap of 0 sends every clip that is not pinned away.
        assert_eq!(cache.trim(0).len(), 2);
        assert_eq!((cache.len(), cache.bytes()), (1, 10));
    }

    #[test]
    fn clip_cache_never_evicts_idle_calm_or_the_playing_clip() {
        let mut cache = ClipCache::default();
        cache.set_pinned([ClipId::IdleCalm, ClipId::Talking]);
        cache.insert(ClipId::IdleCalm, resident(1), 0);
        cache.insert(ClipId::Talking, resident(1), 0);
        cache.insert(ClipId::Sad, resident(1), 1);
        let gone = cache.insert(ClipId::Happy, resident(1), 1);
        assert_eq!(gone, vec![ClipId::Sad]);
        assert!(cache.contains(ClipId::IdleCalm) && cache.contains(ClipId::Talking));
        assert_eq!(cache.trim(0), vec![ClipId::Happy]);
        assert!(cache.contains(ClipId::IdleCalm) && cache.contains(ClipId::Talking));
        // The playing clip changed: the old one can now go.
        cache.set_pinned([ClipId::IdleCalm, ClipId::Sad]);
        assert_eq!(cache.insert(ClipId::Sad, resident(1), 0), vec![ClipId::Talking]);
    }

    #[test]
    fn pick_scale_uses_2x_only_from_the_configured_ppp_and_falls_back_to_1x_without_the_file() {
        let cfg = PlaybackCfg::default();
        assert_eq!(pick_scale(1.0, &cfg, || true), Scale::X1);
        assert_eq!(pick_scale(1.49, &cfg, || true), Scale::X1);
        assert_eq!(pick_scale(1.5, &cfg, || true), Scale::X2);
        assert_eq!(pick_scale(2.0, &cfg, || true), Scale::X2);
        assert_eq!(pick_scale(2.0, &cfg, || false), Scale::X1, "no 2x file");
        assert_eq!(resident_cap(Scale::X1, &cfg), 9);
        assert_eq!(resident_cap(Scale::X2, &cfg), 2);
        assert_eq!((Scale::X1.tag(), Scale::X2.tag()), ("1x", "2x"));
    }
}
