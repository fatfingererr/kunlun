//! The character: animated clips, the face they show, and the parameters she keeps.
//!
//! * [`manifest`], [`timeline`], [`player`], [`loader`], [`draw`]: the clips, from the file to the
//!   screen. Decoding runs on a thread; everything that decides what to show is pure.
//! * [`emotion`], [`params`], [`rule`]: what the face shows and what moves the parameters. Pure,
//!   with the clock as an argument.
//! * [`still`]: stills that stand in for the calm loop, crossfaded with the animation. Two sets
//!   use them, both about the chart, whose place comes from the layout
//!   ([`CharacterState::set_chart_area`]):
//!   * [`point`]: the hand that points at the height of a right click on the chart for a few
//!     seconds;
//!   * [`gaze`]: the eyes that follow the pointer over the chart while she does not point.
//! * [`speech`]: the few words she says while she thinks, shown under her name. What she thinks
//!   about comes from the window ([`CharacterState::topic`]).
//! * [`CharacterState`] puts them together once a frame.
//!
//! The figure can be hidden ([`CharacterState::set_hidden`]): the clips and the stills are dropped,
//! nothing is decoded, no face is queued and no frame is asked for, while the parameters move and
//! her words show as before.

pub mod draw;
pub mod emotion;
pub mod gaze;
pub mod loader;
pub mod manifest;
pub mod params;
pub mod player;
pub mod point;
pub mod rule;
pub mod speech;
pub mod still;
pub mod timeline;
pub mod validate;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use egui::{ColorImage, Context, TextureHandle, TextureOptions};
use kunlun_client::Price;
use kunlun_trading_app::app::ChartView;
use kunlun_trading_app::model::chart::ChartIndicators;

use self::emotion::{Emotion, EmotionEvent, EmotionInputs, SurpriseCause};
use self::loader::{pick_scale, resident_cap, resident_of, ClipCache, ClipLoader, Decoded, Scale, Uploader};
use self::manifest::{ClipId, EmotionCfg, Manifest, CLIPS_DIR};
use self::params::{ParamEvent, Params};
use self::player::{DrawPlan, Player};
use self::point::Hand;
use self::rule::GapWatch;
use self::speech::{Speech, SpeechPlan, Topic};
use self::still::{ChartArea, Crossfade, FacePlan, Pic, StillGate, StillSet, Stills, StillsLoader};
use crate::chan::view::AccountView;
use crate::chan::ChanState;

/// Length of one bar of the parameters' drift, in microseconds.
pub const BAR_US: u64 = 300_000_000;
/// How long the thinking loop is held when the program asks for it, in seconds.
const THINKING_HOLD_S: f64 = 3.0;

/// The 5-minute slot that `now_us` is in; the parameters drift once when it changes.
pub fn bar_slot(now_us: u64) -> u64 {
    now_us / BAR_US
}

/// Whether the slot of `now_us` is not the one last looked at; the first look only learns it.
fn slot_advanced(last: &mut Option<u64>, now_us: u64) -> bool {
    let slot = bar_slot(now_us);
    let advanced = last.is_some_and(|l| l != slot);
    *last = Some(slot);
    advanced
}

/// The folders a character pack may be read from: next to the executable and, in a debug build,
/// in the source tree.
pub fn pack_dirs(exe_dir: Option<&Path>) -> Vec<PathBuf> {
    crate::ui::character_panel::character_dirs(exe_dir)
}

/// The first folder that holds a pack: one with `character.toml`, else one with a `clips` folder.
pub fn find_pack(dirs: &[PathBuf]) -> Option<PathBuf> {
    dirs.iter()
        .find(|d| d.join(manifest::FILE).is_file())
        .or_else(|| dirs.iter().find(|d| d.join(CLIPS_DIR).is_dir()))
        .cloned()
}

/// Uploads frames as egui textures.
struct EguiUploader<'a>(&'a Context);

impl Uploader for EguiUploader<'_> {
    type Tex = TextureHandle;

    fn upload(&mut self, name: &str, image: ColorImage) -> TextureHandle {
        self.0.load_texture(name, image, TextureOptions::LINEAR)
    }
}

/// One set of stills: the eyes that follow the pointer, or the hand that points.
enum SetState {
    /// Not looked for since the figure was last shown
    Unknown,
    /// Being decoded
    Loading(StillsLoader),
    /// In memory
    Ready(Stills<TextureHandle>),
    /// The pack has no complete set at the clips' scale, or it could not be read
    Off,
}

impl SetState {
    /// The stills, once they are in memory.
    fn ready(&self) -> Option<&Stills<TextureHandle>> {
        match self {
            SetState::Ready(s) => Some(s),
            _ => None,
        }
    }
}

/// A holding's reference level of R, kept until the next bar or new bars.
#[derive(Debug, Clone, Copy)]
struct LevelEntry {
    slot: u64,
    bars: usize,
    level: Option<Price>,
}

/// The `ParamEvent`'s face, when it has one.
fn emotion_of(e: ParamEvent, win_streak: u32) -> Option<EmotionEvent> {
    match e {
        ParamEvent::ProfitExit { r } => Some(EmotionEvent::ProfitExit { r, streak: win_streak }),
        ParamEvent::StopOut => Some(EmotionEvent::StopOut),
        ParamEvent::PositionSoldByOther => Some(EmotionEvent::Surprised(SurpriseCause::PositionSold)),
        ParamEvent::OrderRejected => Some(EmotionEvent::Surprised(SurpriseCause::Rejected)),
        ParamEvent::GapOrBreakout { .. } => Some(EmotionEvent::Surprised(SurpriseCause::Gap)),
        _ => None,
    }
}

/// The animation, the face and the timers of the character.
pub struct CharacterState {
    /// What `character.toml` holds
    pub manifest: Manifest,
    /// The folder of the pack, when there is one
    dir: Option<PathBuf>,
    /// A chat reply is streaming, or she is explaining what she did to the player's order
    pub chatting: bool,
    /// A decision round is running
    pub deciding: bool,
    /// A loop clip held on screen by hand, instead of the one the state asks for
    pub forced: Option<ClipId>,
    /// What she thinks about while she decides; the window sets it each frame
    pub topic: Topic,
    /// The chart took the right click as its own (it is on a drawing, or a drawing tool is picked),
    /// so it is no price she points at; the window sets it each frame
    pub chart_holds_click: bool,
    /// Words held under her name by hand, shown whatever she does
    pub held_words: Option<&'static str>,
    /// The figure is hidden: nothing is decoded, drawn or animated
    hidden: bool,
    emotion: Emotion,
    player: Player,
    loader: ClipLoader,
    cache: ClipCache<TextureHandle>,
    scale: Option<Scale>,
    requested: BTreeSet<ClipId>,
    failed: BTreeSet<ClipId>,
    prefetched: bool,
    plan: DrawPlan,
    gaze_stills: SetState,
    point_stills: SetState,
    crossfade: Crossfade,
    hand: Hand,
    /// Until when her face is the thinking loop whatever else she does, on the clock of `now_s`
    thinking_until: f64,
    face: FacePlan,
    speech: Speech,
    speech_plan: SpeechPlan,
    /// Where the chart was drawn in the last frame
    chart: Option<ChartArea>,
    gap: GapWatch,
    last_slot: Option<u64>,
    last_look_s: u64,
    levels: BTreeMap<String, LevelEntry>,
    account: Option<String>,
    tense: bool,
    now_s: f64,
}

impl CharacterState {
    /// The character of the pack found in `dirs` (the built-in values and no clips without one);
    /// `ctx` is woken when a clip is decoded.
    pub fn new(ctx: &Context, dirs: &[PathBuf]) -> Self {
        let dir = find_pack(dirs);
        let manifest = match &dir {
            Some(d) => {
                let (m, note) = Manifest::load(d);
                if let Some(note) = note {
                    tracing::warn!("chan.character: manifest.invalid {note}");
                }
                m
            }
            None => Manifest::default(),
        };
        let waker = ctx.clone();
        let player = Player::new(
            ClipId::IdleCalm,
            f64::from(manifest.playback.fade_ms) / 1000.0,
            manifest.once_clips(),
        );
        CharacterState {
            manifest,
            dir,
            chatting: false,
            deciding: false,
            chart_holds_click: false,
            forced: None,
            topic: Topic::default(),
            held_words: None,
            hidden: false,
            emotion: Emotion::default(),
            player,
            loader: ClipLoader::new(move || waker.request_repaint()),
            cache: ClipCache::default(),
            scale: None,
            requested: BTreeSet::new(),
            failed: BTreeSet::new(),
            prefetched: false,
            plan: DrawPlan::default(),
            gaze_stills: SetState::Unknown,
            point_stills: SetState::Unknown,
            crossfade: Crossfade::default(),
            hand: Hand::default(),
            thinking_until: 0.0,
            face: FacePlan::default(),
            speech: Speech::default(),
            speech_plan: SpeechPlan::default(),
            chart: None,
            gap: GapWatch::default(),
            last_slot: None,
            last_look_s: 0,
            levels: BTreeMap::new(),
            account: None,
            tense: false,
            now_s: 0.0,
        }
    }

    /// What to draw this frame.
    pub fn plan(&self) -> &DrawPlan {
        &self.plan
    }

    /// The clips in memory.
    pub fn cache(&self) -> &ClipCache<TextureHandle> {
        &self.cache
    }

    /// What the face is made of this frame: the animation, a still of the eyes or of the pointing
    /// hand, or a crossfade between two of them.
    pub fn face(&self) -> &FacePlan {
        &self.face
    }

    fn set_state(&self, set: StillSet) -> &SetState {
        match set {
            StillSet::Gaze => &self.gaze_stills,
            StillSet::Point => &self.point_stills,
        }
    }

    fn set_state_mut(&mut self, set: StillSet) -> &mut SetState {
        match set {
            StillSet::Gaze => &mut self.gaze_stills,
            StillSet::Point => &mut self.point_stills,
        }
    }

    /// The stills of `set`, once they are in memory.
    pub fn stills(&self, set: StillSet) -> Option<&Stills<TextureHandle>> {
        self.set_state(set).ready()
    }

    /// The texture of the still `pic`, once its set is in memory; `None` for the animation.
    pub fn still(&self, pic: Pic) -> Option<&TextureHandle> {
        let (set, n) = pic.still()?;
        self.stills(set)?.get(n)
    }

    /// What to draw of her words this frame.
    pub fn speech(&self) -> &SpeechPlan {
        &self.speech_plan
    }

    /// Where the chart is on screen, `None` while it is not shown; the eyes follow the pointer
    /// over it and the hand points at the height of a right click on it.
    pub fn set_chart_area(&mut self, area: Option<ChartArea>) {
        self.chart = area;
    }

    /// The files in use: 2x on a screen that wants it and has the files.
    pub fn scale(&self) -> Scale {
        self.scale.unwrap_or(Scale::X1)
    }

    /// The clip that plays now.
    pub fn playing(&self) -> Option<ClipId> {
        self.player.current()
    }

    /// Whether a holding is tense, as of the last frame.
    pub fn is_tense(&self) -> bool {
        self.tense
    }

    /// Whether the figure is hidden.
    pub fn is_hidden(&self) -> bool {
        self.hidden
    }

    /// Hides or shows the figure. Hiding drops the clips and the stills in memory (their textures are
    /// freed), the clip on screen and the faces waiting, so a hidden figure costs neither memory nor
    /// repaints; showing it again loads them anew, `idle_calm` first. Her words are no part of the
    /// figure and stay.
    pub fn set_hidden(&mut self, hidden: bool) {
        if hidden == self.hidden {
            return;
        }
        self.hidden = hidden;
        tracing::info!("chan.character: hidden={hidden}");
        if hidden {
            self.cache = ClipCache::default();
            self.scale = None;
            self.requested.clear();
            self.failed.clear();
            self.prefetched = false;
            self.forced = None;
            self.emotion = Emotion::default();
            self.player = Player::new(
                ClipId::IdleCalm,
                f64::from(self.manifest.playback.fade_ms) / 1000.0,
                self.manifest.once_clips(),
            );
            self.plan = DrawPlan::default();
            self.gaze_stills = SetState::Unknown;
            self.point_stills = SetState::Unknown;
            self.crossfade = Crossfade::default();
            self.hand = Hand::default();
            self.thinking_until = 0.0;
            self.face = FacePlan::default();
        }
    }

    /// The face's input at the last frame is not stored; this is what it would be for `calm`.
    fn inputs(&self, calm: f32) -> EmotionInputs {
        let thinking = self.thinking_held();
        EmotionInputs {
            calm,
            tense: self.tense,
            chatting: self.chatting && !thinking,
            deciding: self.deciding || thinking,
        }
    }

    /// Makes her face the thinking loop for a few seconds, over whatever else she does; a hidden
    /// figure shows no face.
    pub fn hold_thinking(&mut self) {
        if !self.hidden {
            self.thinking_until = self.now_s + THINKING_HOLD_S;
        }
    }

    /// The band of the chart her hand points at, as of the last frame.
    pub fn pointing_at(&self) -> Option<u8> {
        self.hand.band()
    }

    /// Whether her face is held on the thinking loop by [`CharacterState::hold_thinking`].
    pub fn thinking_held(&self) -> bool {
        self.now_s < self.thinking_until
    }

    /// Makes her point at `band` of the chart (1 at the top to 10) until
    /// [`CharacterState::stop_pointing`], over the face she has: the talking loop does not stop it,
    /// an event waits. Nothing happens for a hidden figure, a loop clip held by hand, or a pack
    /// without the pointing stills.
    pub fn point_at(&mut self, band: u8) {
        if self.hidden || self.forced.is_some() {
            return;
        }
        self.hand.hold(band);
    }

    /// Takes down the hand [`CharacterState::point_at`] put up; the pointing a right click asked for
    /// goes on.
    pub fn stop_pointing(&mut self) {
        self.hand.release();
    }

    /// Applies `e` to the parameters and lets her face show it; a hidden figure shows no face.
    pub fn apply_event(&mut self, params: &mut Params, e: ParamEvent) {
        params.apply(e, &self.manifest.deltas);
        if let Some(face) = emotion_of(e, params.win_streak) {
            self.express(face);
        }
    }

    /// Lets her face show `e` (a face asked for, not a change of her parameters); a hidden figure
    /// shows no face.
    pub fn express(&mut self, e: EmotionEvent) {
        if !self.hidden {
            self.emotion.push_event(e, self.now_s);
        }
    }

    /// Plays `clip` by hand: a loop clip stays until [`CharacterState::forced`] is cleared, a clip
    /// that plays once plays once. A hidden figure plays nothing.
    pub fn debug_play(&mut self, clip: ClipId) {
        if self.hidden {
            return;
        }
        if self.manifest.is_once(clip) {
            self.forced = None;
            if self.cache.contains(clip) {
                self.player.play(clip, self.now_s);
            } else {
                self.ensure(clip);
            }
        } else {
            self.forced = Some(clip);
            self.ensure(clip);
        }
    }

    fn pack_path(&self, clip: ClipId, scale: Scale) -> Option<PathBuf> {
        self.dir.as_deref().map(|d| self.manifest.clip_path(d, clip, scale))
    }

    /// Asks for `clip` unless it is resident, asked for or failed.
    fn ensure(&mut self, clip: ClipId) {
        if self.cache.contains(clip) || self.requested.contains(&clip) || self.failed.contains(&clip) {
            return;
        }
        let scale = self.scale();
        let mut path = self.pack_path(clip, scale);
        if path.as_ref().is_some_and(|p| !p.is_file()) && scale == Scale::X2 {
            path = self.pack_path(clip, Scale::X1);
        }
        match path {
            Some(path) if path.is_file() => {
                self.requested.insert(clip);
                self.loader.request(clip, path);
            }
            _ => {
                self.failed.insert(clip);
            }
        }
    }

    /// Chooses the files, asks for `idle_calm` first and starts decoding the stills of the eyes and
    /// those of the pointing hand at the same scale.
    fn start(&mut self, ctx: &Context) {
        if self.scale.is_some() {
            return;
        }
        let dir = self.dir.clone();
        let manifest = &self.manifest;
        let scale = pick_scale(ctx.pixels_per_point(), &manifest.playback, || {
            dir.as_deref()
                .is_some_and(|d| manifest.clip_path(d, ClipId::IdleCalm, Scale::X2).is_file())
        });
        self.scale = Some(scale);
        tracing::info!(
            "chan.character: start scale={} pack={}",
            scale.tag(),
            self.dir
                .as_ref()
                .map_or("none".to_string(), |d| d.display().to_string())
        );
        self.ensure(ClipId::IdleCalm);
        for set in StillSet::ALL {
            let state = match self.dir.as_deref().and_then(|d| still::set_paths(d, set, scale)) {
                Some(paths) => {
                    let waker = ctx.clone();
                    SetState::Loading(StillsLoader::new(set, paths, move || waker.request_repaint()))
                }
                None => {
                    tracing::info!(
                        "chan.character: {}.off reason=\"no set of {} stills at {}\"",
                        set.name(),
                        set.count(),
                        scale.tag()
                    );
                    SetState::Off
                }
            };
            *self.set_state_mut(set) = state;
        }
    }

    /// The clips to have ready besides `idle_calm`, most wanted first.
    fn prefetch(&mut self, wanted: ClipId) {
        let cap = resident_cap(self.scale(), &self.manifest.playback);
        let mut order = vec![ClipId::Thinking, ClipId::Talking, wanted];
        order.extend(ClipId::ALL);
        let mut seen = BTreeSet::from([ClipId::IdleCalm]);
        let order: Vec<ClipId> = order.into_iter().filter(|c| seen.insert(*c)).take(cap).collect();
        for clip in order {
            self.ensure(clip);
        }
    }

    /// Takes the clips the thread finished: failures are logged, and one clip is uploaded. While
    /// the figure is hidden every finished clip is dropped. The stills are uploaded when they are
    /// decoded.
    fn receive(&mut self, ctx: &Context) {
        for set in StillSet::ALL {
            let SetState::Loading(loader) = self.set_state(set) else {
                continue;
            };
            match loader.try_recv() {
                Some(Ok(decoded)) => {
                    let stills = still::upload_set(set, decoded, &mut EguiUploader(ctx));
                    tracing::info!(
                        "chan.character: {}.ready stills={} bytes={}",
                        set.name(),
                        stills.len(),
                        stills.bytes()
                    );
                    *self.set_state_mut(set) = SetState::Ready(stills);
                }
                Some(Err(why)) => {
                    tracing::warn!("chan.character: {}.failed err=\"{why}\"", set.name());
                    *self.set_state_mut(set) = SetState::Off;
                }
                None => {}
            }
        }
        while let Some(done) = self.loader.try_recv() {
            match done {
                Ok(decoded) if self.hidden => {
                    self.requested.remove(&decoded.clip);
                }
                Ok(decoded) => {
                    self.upload(ctx, decoded);
                    break;
                }
                Err((clip, why)) => {
                    tracing::warn!("chan.character: clip.failed clip={} err=\"{why}\"", clip.name());
                    self.requested.remove(&clip);
                    self.failed.insert(clip);
                }
            }
        }
    }

    fn upload(&mut self, ctx: &Context, decoded: Decoded) {
        let clip = decoded.clip;
        let resident = resident_of(
            decoded,
            &mut EguiUploader(ctx),
            self.manifest.is_once(clip),
            self.manifest.playback.tolerance_ms,
        );
        self.requested.remove(&clip);
        let cap = resident_cap(self.scale(), &self.manifest.playback);
        let gone = self.cache.insert(clip, resident, cap);
        for g in gone {
            self.requested.remove(&g);
        }
        tracing::info!(
            "chan.character: clip.ready clip={} resident={} bytes={}",
            clip.name(),
            self.cache.len(),
            self.cache.bytes()
        );
    }

    /// The reference level of every holding, made again after a bar or when its bars changed.
    fn refresh_levels(&mut self, chan: &ChanState, view: &AccountView, chart: &ChartView, slot: u64) {
        self.levels.retain(|s, _| view.holding(s).is_some());
        for h in &view.holdings {
            let Some(state) = chan.feed.bars_of(&h.symbol) else {
                continue;
            };
            let bars = state.bars.len();
            if self
                .levels
                .get(&h.symbol)
                .is_some_and(|e| e.slot == slot && e.bars == bars)
            {
                continue;
            }
            let level = ChartIndicators::of(&state.bars, &chart.vp, &chart.tone)
                .as_ref()
                .and_then(rule::suggested_stop);
            self.levels.insert(h.symbol.clone(), LevelEntry { slot, bars, level });
        }
    }

    /// Looks at the first bars of the day of the symbols she watches and returns how many opened
    /// with a gap that was not told yet.
    fn new_gaps(&mut self, chan: &ChanState, day: u32) -> usize {
        let mut count = 0;
        for item in chan.attention() {
            let Some(state) = chan.feed.bars_of(&item.symbol) else {
                continue;
            };
            let Some((open, prev)) = rule::gap_inputs(&state.bars, day, state.prev_close) else {
                continue;
            };
            if self.gap.check(&item.symbol, day, open, prev) {
                tracing::info!("chan.character: gap symbol={} day={day}", item.symbol);
                count += 1;
            }
        }
        count
    }

    /// One frame: takes the clips that were decoded, moves the parameters with the clock, picks
    /// the face and her words and asks the window for the next frame. `chan.params` is what
    /// `state.json` keeps. A hidden figure only moves the parameters and has her words.
    pub fn step(&mut self, ctx: &Context, chan: &mut ChanState, chart: &ChartView, now_us: u64) {
        self.now_s = ctx.input(|i| i.time);
        if !self.hidden {
            self.start(ctx);
        }
        self.receive(ctx);

        if chan.account().map(str::to_string) != self.account {
            self.account = chan.account().map(str::to_string);
            self.gap.clear();
            self.levels.clear();
            self.last_slot = None;
            self.last_look_s = 0;
            self.tense = false;
            self.hand.release();
            self.thinking_until = 0.0;
        }
        let view = chan.view.clone();
        let cfg = self.manifest.emotion;
        if let Some(view) = &view {
            let slot = bar_slot(now_us);
            if view.trading_day && chan.params.on_day(view.day, &self.manifest.deltas) {
                tracing::info!("chan.character: day.start day={}", view.day);
            }
            if slot_advanced(&mut self.last_slot, now_us) {
                if view.trading_day && crate::chan::feed::in_session(now_us) {
                    chan.params.on_bar(now_us, &self.manifest.deltas);
                } else {
                    chan.params.recover(now_us);
                }
            }
            self.refresh_levels(chan, view, chart, slot);
            let second = now_us / 1_000_000;
            if second != self.last_look_s {
                self.last_look_s = second;
                if view.trading_day {
                    for _ in 0..self.new_gaps(chan, view.day) {
                        self.apply_event(&mut chan.params, ParamEvent::GapOrBreakout { at_us: now_us });
                    }
                }
            }
            let levels = &self.levels;
            self.tense = rule::any_tense(view, &|s| levels.get(s).and_then(|e| e.level), &cfg);
        }
        self.speak();
        if self.speech_plan.fading {
            ctx.request_repaint();
        }
        if self.hidden {
            return;
        }

        let inputs = self.inputs(chan.params.calm);
        // While a still is on screen, or on its way on or off, the calm loop stays under it and the
        // events wait: a change shows once the animation is back. The pointing hand goes before
        // the eyes.
        let free = self.may_show_still(&inputs, &cfg);
        let want = match self.pointed_band(ctx, free) {
            Some(band) => Pic::Point(band),
            None => self.gazed_band(ctx, free).map_or(Pic::Animation, Pic::Gaze),
        };
        if self.crossfade.turn(want, self.now_s) {
            self.player.restart(self.now_s);
        }
        if !self.crossfade.holds(self.now_s) {
            self.follow_pick(&inputs, &cfg);
        }
        let mut pinned = vec![ClipId::IdleCalm];
        pinned.extend(self.player.on_screen());
        for clip in &pinned {
            self.cache.touch(*clip);
        }
        self.cache.set_pinned(pinned);

        let cache = &self.cache;
        self.plan = self.player.frame(self.now_s, &|c| cache.get(c).map(|r| &r.timeline));
        self.face = self.crossfade.frame(self.now_s);
        if view.is_some() {
            // One wake-up: the next frame of the animation, or the end of the pointing.
            let deadline = self.hand.left_s(self.now_s);
            match still::repaint_delay(&self.face, &self.plan, ctx.input(|i| i.predicted_dt), deadline) {
                Some(delay) => ctx.request_repaint_after(delay),
                None => ctx.request_repaint(),
            }
        }
    }

    /// Her words of the moment: those held by hand, else while she decides those of what she thinks
    /// about, else none.
    fn speak(&mut self) {
        let words = match self.held_words {
            Some(w) => Some(w.to_string()),
            None => self
                .deciding
                .then(|| speech::words(&self.topic, self.speech.words()).to_string()),
        };
        self.speech.think(words.as_deref(), self.now_s);
        self.speech_plan = self.speech.frame(self.now_s);
    }

    /// Picks the face of the moment and hands it to the player: the loop clip (the one held by
    /// hand first) and the one-shot clip of the event that goes first, each once it is in memory.
    fn follow_pick(&mut self, inputs: &EmotionInputs, cfg: &EmotionCfg) {
        let mut pick = self.emotion.pick(inputs, self.now_s, cfg);
        if let Some(forced) = self.forced {
            pick.loop_clip = forced;
        }
        if !self.prefetched && self.cache.contains(ClipId::IdleCalm) {
            self.prefetched = true;
            self.prefetch(pick.loop_clip);
        }
        let once = pick.once_clip.filter(|c| {
            let ready = self.cache.contains(*c);
            if !ready {
                self.ensure(*c);
            }
            ready
        });
        let base = if self.cache.contains(pick.loop_clip) {
            Some(pick.loop_clip)
        } else {
            self.ensure(pick.loop_clip);
            self.cache.contains(ClipId::IdleCalm).then_some(ClipId::IdleCalm)
        };
        if let Some(base) = base {
            if self.player.current().is_none() {
                self.player.play(base, self.now_s);
            }
            if let Some(once) = once {
                self.player.play(once, self.now_s);
            }
            self.player.set_base(base, self.now_s);
        }
    }

    /// Whether a still may stand in for the face: it is the calm loop alone and nothing is about
    /// to change it.
    fn may_show_still(&self, inputs: &EmotionInputs, cfg: &EmotionCfg) -> bool {
        still::may_show(&StillGate {
            loop_clip: self.forced.unwrap_or_else(|| Emotion::loop_clip(inputs, cfg)),
            playing: self.player.current(),
            player_fading: self.player.is_fading(),
            waiting: self.emotion.waiting(),
            chatting: self.chatting,
            deciding: self.deciding,
            forced: self.forced.is_some(),
            hidden: self.hidden,
        })
    }

    /// The band of the chart the hand points at: the one the program holds it at, else the band of
    /// the last right click on the chart for a few seconds while the face is `free` for a still.
    /// None without the pointing stills in memory, with a loop clip held by hand, or before the
    /// animation is on: a still stands over the animation, which does not begin under it.
    fn pointed_band(&mut self, ctx: &Context, free: bool) -> Option<u8> {
        if self.point_stills.ready().is_none() || self.forced.is_some() || self.player.current().is_none() {
            self.hand = Hand::default();
            return None;
        }
        let click = ctx.input(point::right_click).filter(|_| !self.chart_holds_click);
        let band = point::clicked_band(self.chart, click, |p| ctx.layer_id_at(p));
        if let Some(b) = band.filter(|_| free) {
            tracing::debug!("chan.character: point band={b}");
        }
        self.hand.step(band, free, self.now_s)
    }

    /// The band of the chart the eyes look at: the pointer's, while the stills are in memory, the
    /// face is `free` for a still and the pointer is over the chart with no window above it.
    fn gazed_band(&self, ctx: &Context, free: bool) -> Option<u8> {
        if !free || self.gaze_stills.ready().is_none() {
            return None;
        }
        let area = self.chart?;
        let pointer = ctx
            .input(|i| i.pointer.hover_pos())
            .filter(|p| ctx.layer_id_at(*p) == Some(area.layer));
        gaze::band_of(Some(area.rect), pointer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bar_slot_changes_once_per_five_minutes() {
        let base = 1_700_000_100_000_000u64 / BAR_US * BAR_US;
        assert_eq!(bar_slot(base), bar_slot(base + BAR_US - 1));
        assert_eq!(bar_slot(base) + 1, bar_slot(base + BAR_US));
        let mut last = None;
        assert!(
            !slot_advanced(&mut last, base + 5),
            "the first look only learns the slot"
        );
        assert!(!slot_advanced(&mut last, base + 1_000_000));
        assert!(!slot_advanced(&mut last, base + BAR_US - 1));
        assert!(slot_advanced(&mut last, base + BAR_US));
        assert!(!slot_advanced(&mut last, base + BAR_US + 10));
        assert!(slot_advanced(&mut last, base + 3 * BAR_US), "a long sleep is one step");
        assert!(!slot_advanced(&mut last, base + 3 * BAR_US + 1));
    }

    #[test]
    fn a_pack_is_found_by_its_manifest_or_its_clips_folder() {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        let dirs = vec![a.path().to_path_buf(), b.path().to_path_buf()];
        assert_eq!(find_pack(&dirs), None);
        std::fs::create_dir(b.path().join(CLIPS_DIR)).unwrap();
        assert_eq!(find_pack(&dirs).as_deref(), Some(b.path()));
        std::fs::write(a.path().join(manifest::FILE), "").unwrap();
        assert_eq!(find_pack(&dirs).as_deref(), Some(a.path()));
    }

    #[test]
    fn the_events_that_surprise_her_show_a_face() {
        let streak = 3;
        assert_eq!(
            emotion_of(ParamEvent::ProfitExit { r: 0.5 }, streak),
            Some(EmotionEvent::ProfitExit { r: 0.5, streak: 3 })
        );
        assert_eq!(emotion_of(ParamEvent::StopOut, streak), Some(EmotionEvent::StopOut));
        for e in [
            ParamEvent::PositionSoldByOther,
            ParamEvent::OrderRejected,
            ParamEvent::GapOrBreakout { at_us: 0 },
        ] {
            assert!(
                matches!(emotion_of(e, streak), Some(EmotionEvent::Surprised(_))),
                "{e:?}"
            );
        }
        for e in [
            ParamEvent::PlayerTookAdvice,
            ParamEvent::OrderCancelledByOther,
            ParamEvent::WatchPaidOff,
        ] {
            assert_eq!(emotion_of(e, streak), None, "{e:?}");
        }
    }

    /// A pack folder whose only clip is `idle_calm` at 1x, the 80/160/80 ms fixture.
    fn pack_with_one_clip() -> tempfile::TempDir {
        let pack = tempfile::tempdir().unwrap();
        std::fs::create_dir(pack.path().join(CLIPS_DIR)).unwrap();
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures")
            .join("mini_loop.webp");
        std::fs::copy(fixture, pack.path().join(CLIPS_DIR).join("idle_calm@1x.webp")).unwrap();
        pack
    }

    fn chart_view() -> ChartView {
        ChartView {
            days: 1,
            stick_right: true,
            pad_bars: 3,
            vp_enabled: true,
            vp: kunlun_trading_app::model::volume_profile::VpParams::default(),
            vp_width: 0.3,
            tone_enabled: true,
            tone: kunlun_trading_app::model::volume_tone::ToneParams::default(),
        }
    }

    /// One frame at the egui time `time`; the repaint delay it asked for and whether it drew a picture.
    fn run_frame(
        ctx: &Context,
        ch: &mut CharacterState,
        chan: &mut ChanState,
        time: f64,
    ) -> (std::time::Duration, bool) {
        let (delay, drawn) = run_input(ctx, ch, chan, time, Vec::new(), false);
        (delay, !drawn.is_empty())
    }

    /// One frame at the egui time `time` with `events`, and with `cover` an area over the whole
    /// screen; the repaint delay it asked for and the textures of the pictures it drew.
    fn run_input(
        ctx: &Context,
        ch: &mut CharacterState,
        chan: &mut ChanState,
        time: f64,
        events: Vec<egui::Event>,
        cover: bool,
    ) -> (std::time::Duration, Vec<egui::TextureId>) {
        let view = chart_view();
        let out = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(400.0, 700.0))),
                time: Some(time),
                events,
                ..Default::default()
            },
            |ctx| {
                ch.step(ctx, chan, &view, 1_700_000_000_000_000);
                egui::CentralPanel::default().show(ctx, |ui| {
                    let rect = ui.max_rect();
                    if let Some(size) = draw::picture_size(ch.plan(), ch.cache(), 1.0) {
                        draw::paint_face(
                            ui.painter(),
                            draw::fit_rect(rect, size),
                            ch.face(),
                            ch.plan(),
                            ch.cache(),
                            &|pic| ch.still(pic).map(TextureHandle::id),
                        );
                    }
                });
                if cover {
                    egui::Area::new(egui::Id::new("cover"))
                        .fixed_pos(egui::Pos2::ZERO)
                        .show(ctx, |ui| ui.allocate_space(egui::vec2(400.0, 700.0)));
                }
            },
        );
        fn meshes(shape: &egui::Shape, out: &mut Vec<egui::TextureId>) {
            match shape {
                egui::Shape::Mesh(m) if m.texture_id != egui::TextureId::default() => out.push(m.texture_id),
                egui::Shape::Vec(v) => v.iter().for_each(|s| meshes(s, out)),
                _ => {}
            }
        }
        let mut drawn = Vec::new();
        for clipped in &out.shapes {
            meshes(&clipped.shape, &mut drawn);
        }
        let delay = out
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .map_or(std::time::Duration::MAX, |v| v.repaint_delay);
        (delay, drawn)
    }

    #[test]
    fn the_character_panel_frame_draws_and_asks_for_the_next_frame() {
        let pack = pack_with_one_clip();
        let ctx = Context::default();
        let mut ch = CharacterState::new(&ctx, &[pack.path().to_path_buf()]);
        let mut chan = ChanState::new(None, std::sync::Arc::new(|| {}), 0);
        chan.view = Some(AccountView::default());
        // Before the clip is in memory nothing is drawn.
        let (_, drew) = run_frame(&ctx, &mut ch, &mut chan, 5.0);
        assert!(!drew);
        assert_eq!(ch.playing(), None);
        let started = std::time::Instant::now();
        while !ch.cache().contains(ClipId::IdleCalm) {
            assert!(started.elapsed().as_secs() < 20, "the clip was not decoded");
            std::thread::sleep(std::time::Duration::from_millis(5));
            run_frame(&ctx, &mut ch, &mut chan, 5.0);
        }
        assert_eq!(ch.cache().bytes(), 3 * 16 * 16 * 4);
        assert_eq!(ch.playing(), Some(ClipId::IdleCalm));
        // The thread's wake-up has long passed; the clip started at egui time 5.0.
        std::thread::sleep(std::time::Duration::from_millis(50));
        run_frame(&ctx, &mut ch, &mut chan, 5.0);
        let (delay, drew) = run_frame(&ctx, &mut ch, &mut chan, 5.0);
        assert!(drew, "a picture of the clip is drawn");
        assert_eq!(ch.plan().layers.len(), 1);
        assert_eq!(ch.plan().layers[0].frame, 0);
        // The first frame lasts 80 ms; the tolerance takes 4 ms and egui takes a frame time off
        // the delay again, which the request added: 76 ms are left.
        let ms = delay.as_secs_f64() * 1000.0;
        assert!((ms - 76.0).abs() < 1.0, "{ms} ms");
        // Part-way through the first frame the wait is the rest of it (52 ms in, 4 ms of tolerance),
        // and then the frame changes.
        let (delay, _) = run_frame(&ctx, &mut ch, &mut chan, 5.052);
        let ms = delay.as_secs_f64() * 1000.0;
        assert!((ms - 24.0).abs() < 2.0, "{ms} ms");
        run_frame(&ctx, &mut ch, &mut chan, 5.1);
        assert_eq!(ch.plan().layers[0].frame, 1);
        // Without a session nothing is asked for.
        chan.view = None;
        let (delay, _) = run_frame(&ctx, &mut ch, &mut chan, 5.11);
        assert!(delay > std::time::Duration::from_secs(3600), "{delay:?}");
    }

    #[test]
    fn a_pack_without_clips_draws_nothing_and_does_not_panic() {
        let pack = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let mut ch = CharacterState::new(&ctx, &[pack.path().to_path_buf()]);
        let mut chan = ChanState::new(None, std::sync::Arc::new(|| {}), 0);
        for k in 0..3 {
            let (_, drew) = run_frame(&ctx, &mut ch, &mut chan, f64::from(k));
            assert!(!drew);
        }
        assert!(ch.plan().layers.is_empty());
        assert_eq!(ch.cache().len(), 0);
        ch.debug_play(ClipId::Happy);
        ch.debug_play(ClipId::Talking);
        assert_eq!(ch.forced, Some(ClipId::Talking));
    }

    #[test]
    fn a_hidden_figure_loads_nothing_asks_for_no_frame_and_comes_back_when_shown() {
        let pack = pack_with_one_clip();
        let ctx = Context::default();
        let mut ch = CharacterState::new(&ctx, &[pack.path().to_path_buf()]);
        let mut chan = ChanState::new(None, std::sync::Arc::new(|| {}), 0);
        chan.view = Some(AccountView::default());
        ch.set_hidden(true);
        for k in 0..10 {
            let (delay, drew) = run_frame(&ctx, &mut ch, &mut chan, 1.0 + f64::from(k) * 0.05);
            assert!(!drew, "nothing is drawn");
            // egui itself asks for a frame or two while a new context settles its fonts.
            if k >= 2 {
                assert!(
                    delay > std::time::Duration::from_secs(3600),
                    "no frame is asked for at {k}: {delay:?}"
                );
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(ch.cache().len(), 0);
        assert_eq!(ch.loader.pending(), 0, "nothing was sent to be decoded");
        assert_eq!(ch.playing(), None);
        // The parameters move, the face does not.
        let mut params = std::mem::take(&mut chan.params);
        ch.apply_event(&mut params, ParamEvent::ProfitExit { r: 1.0 });
        assert_eq!(params.win_streak, 1);
        chan.params = params;
        ch.express(EmotionEvent::StopOut);
        ch.debug_play(ClipId::Happy);
        assert_eq!(ch.emotion.waiting(), 0);
        assert_eq!(ch.forced, None);

        // Shown again: `idle_calm` is loaded and plays.
        ch.set_hidden(false);
        let started = std::time::Instant::now();
        while ch.playing() != Some(ClipId::IdleCalm) {
            assert!(started.elapsed().as_secs() < 20, "the clip was not decoded");
            std::thread::sleep(std::time::Duration::from_millis(5));
            run_frame(&ctx, &mut ch, &mut chan, 2.0);
        }
        let textures = ctx.tex_manager().read().num_allocated();
        let (_, drew) = run_frame(&ctx, &mut ch, &mut chan, 2.01);
        assert!(drew);

        // Hidden again: the clip's textures are freed at once.
        ch.set_hidden(true);
        assert_eq!(ch.cache().len(), 0);
        assert_eq!(ch.playing(), None);
        assert!(ch.plan().layers.is_empty());
        assert_eq!(
            ctx.tex_manager().read().num_allocated(),
            textures - 3,
            "three frames freed"
        );
        let (delay, drew) = run_frame(&ctx, &mut ch, &mut chan, 2.1);
        assert!(!drew);
        assert!(delay > std::time::Duration::from_secs(3600), "{delay:?}");
    }

    #[test]
    fn an_event_plays_its_clip_once_and_fades_back_to_the_base() {
        let pack = pack_with_one_clip();
        // Every clip is the one fixture, so the faces can be told apart by the clip that plays.
        for name in ["thinking", "happy"] {
            std::fs::copy(
                pack.path().join(CLIPS_DIR).join("idle_calm@1x.webp"),
                pack.path().join(CLIPS_DIR).join(format!("{name}@1x.webp")),
            )
            .unwrap();
        }
        let ctx = Context::default();
        let mut ch = CharacterState::new(&ctx, &[pack.path().to_path_buf()]);
        let mut chan = ChanState::new(None, std::sync::Arc::new(|| {}), 0);
        chan.view = Some(AccountView::default());
        let started = std::time::Instant::now();
        while ch.cache().len() < 3 {
            assert!(started.elapsed().as_secs() < 20, "the clips were not decoded");
            std::thread::sleep(std::time::Duration::from_millis(5));
            run_frame(&ctx, &mut ch, &mut chan, 1.0);
        }
        assert_eq!(ch.playing(), Some(ClipId::IdleCalm));
        // A profit: the happy clip plays, the loop clip waits under it.
        let mut params = std::mem::take(&mut chan.params);
        ch.apply_event(&mut params, ParamEvent::ProfitExit { r: 0.5 });
        chan.params = params;
        run_frame(&ctx, &mut ch, &mut chan, 2.0);
        assert_eq!(ch.playing(), Some(ClipId::Happy));
        // Its two frames last 160 ms at most; after that it is over and the base is back.
        run_frame(&ctx, &mut ch, &mut chan, 2.1);
        assert_eq!(ch.playing(), Some(ClipId::Happy));
        run_frame(&ctx, &mut ch, &mut chan, 2.5);
        assert_eq!(ch.playing(), Some(ClipId::IdleCalm));
        // While a decision round runs the face is thinking; when it stops, calm again.
        ch.deciding = true;
        run_frame(&ctx, &mut ch, &mut chan, 3.0);
        assert_eq!(ch.playing(), Some(ClipId::Thinking));
        ch.deciding = false;
        run_frame(&ctx, &mut ch, &mut chan, 4.0);
        assert_eq!(ch.playing(), Some(ClipId::IdleCalm));
        // A clip that is not there (the frustrated one) is replaced by the calm one.
        chan.params.calm = 10.0;
        run_frame(&ctx, &mut ch, &mut chan, 5.0);
        assert_eq!(ch.playing(), Some(ClipId::IdleCalm));
    }

    /// The pack of [`pack_with_one_clip`] with the happy and thinking clips (the same fixture) and
    /// five stills of the eyes at 1x, each of its own colour.
    fn pack_with_gaze() -> tempfile::TempDir {
        let pack = pack_with_one_clip();
        for name in ["happy", "thinking"] {
            std::fs::copy(
                pack.path().join(CLIPS_DIR).join("idle_calm@1x.webp"),
                pack.path().join(CLIPS_DIR).join(format!("{name}@1x.webp")),
            )
            .unwrap();
        }
        std::fs::create_dir(pack.path().join(gaze::GAZE_DIR)).unwrap();
        for band in 1..=gaze::BANDS {
            let mut still = image::RgbaImage::from_pixel(16, 16, image::Rgba([40 * band, 90, 140, 255]));
            still.put_pixel(0, 0, image::Rgba([0, 0, 0, 0]));
            still.save(gaze::still_path(pack.path(), band, Scale::X1)).unwrap();
        }
        pack
    }

    #[test]
    fn the_eyes_follow_the_pointer_over_the_chart_and_give_way_to_an_event() {
        use egui::{Event, LayerId, Pos2, Rect};
        use still::Pic::{Animation, Gaze};

        let pack = pack_with_gaze();
        let ctx = Context::default();
        let mut ch = CharacterState::new(&ctx, &[pack.path().to_path_buf()]);
        let mut chan = ChanState::new(None, std::sync::Arc::new(|| {}), 0);
        chan.view = Some(AccountView::default());
        // The chart is the right half of the screen, 500 points high: bands of 100.
        ch.set_chart_area(Some(ChartArea {
            rect: Rect::from_min_max(Pos2::new(200.0, 0.0), Pos2::new(400.0, 500.0)),
            layer: LayerId::background(),
        }));
        let started = std::time::Instant::now();
        while ch.stills(StillSet::Gaze).is_none() || ch.cache().len() < 3 || ch.playing() != Some(ClipId::IdleCalm) {
            assert!(
                started.elapsed().as_secs() < 20,
                "the clips and stills were not decoded"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
            run_frame(&ctx, &mut ch, &mut chan, 1.0);
        }
        assert_eq!(ch.stills(StillSet::Gaze).unwrap().bytes(), 5 * 16 * 16 * 4);
        let still = |ch: &CharacterState, band: u8| ch.stills(StillSet::Gaze).unwrap().get(band).unwrap().id();
        let calm_frame = |ch: &CharacterState, i: usize| ch.cache().get(ClipId::IdleCalm).unwrap().frames[i].id();
        let pics = |ch: &CharacterState| ch.face().layers.iter().map(|l| l.pic).collect::<Vec<_>>();
        let moved = |x: f32, y: f32| vec![Event::PointerMoved(Pos2::new(x, y))];

        // Off the chart: the animation.
        let (_, drawn) = run_input(&ctx, &mut ch, &mut chan, 2.0, moved(100.0, 50.0), false);
        assert_eq!(pics(&ch), vec![Animation]);
        assert!(drawn.iter().all(|t| *t != still(&ch, 1)));
        // Over the top band: the still of band 1 fades in over the animation, then holds.
        let (delay, drawn) = run_input(&ctx, &mut ch, &mut chan, 3.0, moved(300.0, 50.0), false);
        assert_eq!(pics(&ch), vec![Animation, Gaze(1)]);
        assert!(
            delay < std::time::Duration::from_millis(1),
            "the crossfade draws on: {delay:?}"
        );
        assert_eq!(drawn.last(), Some(&still(&ch, 1)));
        run_input(&ctx, &mut ch, &mut chan, 3.2, Vec::new(), false);
        assert_eq!(pics(&ch), vec![Gaze(1)]);
        // egui draws once more after a frame that asked to be drawn again at once.
        let (delay, drawn) = run_input(&ctx, &mut ch, &mut chan, 3.3, Vec::new(), false);
        assert_eq!(drawn, vec![still(&ch, 1)], "the still alone");
        assert!(
            delay > std::time::Duration::from_millis(900),
            "a still asks for no frame of its own: {delay:?}"
        );
        // The bottom band: a crossfade between the stills.
        run_input(&ctx, &mut ch, &mut chan, 4.0, moved(300.0, 480.0), false);
        assert_eq!(pics(&ch), vec![Gaze(1), Gaze(5)]);
        let (_, drawn) = run_input(&ctx, &mut ch, &mut chan, 4.2, Vec::new(), false);
        assert_eq!(drawn, vec![still(&ch, 5)]);

        // A profit: back to the calm loop from its first frame, and only then the happy clip.
        let mut params = std::mem::take(&mut chan.params);
        ch.apply_event(&mut params, ParamEvent::ProfitExit { r: 0.5 });
        chan.params = params;
        let (_, drawn) = run_input(&ctx, &mut ch, &mut chan, 5.0, Vec::new(), false);
        assert_eq!(pics(&ch), vec![Gaze(5), Animation]);
        assert_eq!(drawn, vec![still(&ch, 5), calm_frame(&ch, 0)]);
        assert_eq!(ch.playing(), Some(ClipId::IdleCalm));
        assert_eq!(ch.emotion.waiting(), 1, "the event waits for the animation");
        run_frame(&ctx, &mut ch, &mut chan, 5.1);
        assert_eq!(ch.playing(), Some(ClipId::IdleCalm));
        run_frame(&ctx, &mut ch, &mut chan, 5.2);
        assert_eq!(ch.playing(), Some(ClipId::Happy));
        assert_eq!(pics(&ch), vec![Animation]);
        // The happy clip ends (320 ms) and fades back to the calm loop (200 ms); then the eyes
        // look at the chart again.
        run_frame(&ctx, &mut ch, &mut chan, 5.6);
        assert_eq!(ch.playing(), Some(ClipId::IdleCalm));
        assert_eq!(pics(&ch), vec![Animation], "not while the player fades");
        run_frame(&ctx, &mut ch, &mut chan, 5.9);
        run_frame(&ctx, &mut ch, &mut chan, 6.0);
        assert_eq!(pics(&ch), vec![Animation, Gaze(5)]);
        run_frame(&ctx, &mut ch, &mut chan, 6.2);
        assert_eq!(pics(&ch), vec![Gaze(5)]);

        // A decision round: back to the calm loop, which goes on to the thinking face.
        ch.deciding = true;
        run_frame(&ctx, &mut ch, &mut chan, 7.0);
        assert_eq!(pics(&ch), vec![Gaze(5), Animation]);
        assert_eq!(ch.playing(), Some(ClipId::IdleCalm));
        run_frame(&ctx, &mut ch, &mut chan, 7.2);
        assert_eq!(pics(&ch), vec![Animation]);
        assert_eq!(ch.playing(), Some(ClipId::Thinking));
        // The round is over: the calm loop fades back in, and then the eyes follow again.
        ch.deciding = false;
        for t in [8.0, 8.5, 8.6] {
            run_frame(&ctx, &mut ch, &mut chan, t);
        }
        assert_eq!(pics(&ch), vec![Animation, Gaze(5)]);
        run_frame(&ctx, &mut ch, &mut chan, 8.8);
        assert_eq!(pics(&ch), vec![Gaze(5)]);

        // An area above the chart, then the pointer leaving the window: the animation.
        for t in [9.0, 9.1, 9.2, 9.5] {
            run_input(&ctx, &mut ch, &mut chan, t, Vec::new(), true);
        }
        assert_eq!(pics(&ch), vec![Animation], "the pointer is over the area");
        for t in [10.0, 10.1, 10.2, 10.5] {
            run_input(&ctx, &mut ch, &mut chan, t, Vec::new(), false);
        }
        assert_eq!(pics(&ch), vec![Gaze(5)]);
        run_input(&ctx, &mut ch, &mut chan, 11.0, vec![Event::PointerGone], false);
        run_input(&ctx, &mut ch, &mut chan, 11.2, Vec::new(), false);
        assert_eq!(pics(&ch), vec![Animation]);

        // Hidden: the stills go with the clips, and come back when shown.
        let textures = ctx.tex_manager().read().num_allocated();
        ch.set_hidden(true);
        assert!(ch.stills(StillSet::Gaze).is_none());
        assert_eq!(pics(&ch), vec![Animation]);
        assert_eq!(
            ctx.tex_manager().read().num_allocated(),
            textures - 5 - 3 * 3,
            "five stills and three clips of three frames freed"
        );
        ch.set_hidden(false);
        let started = std::time::Instant::now();
        while ch.stills(StillSet::Gaze).is_none() {
            assert!(started.elapsed().as_secs() < 20, "the stills were not decoded again");
            std::thread::sleep(std::time::Duration::from_millis(5));
            run_frame(&ctx, &mut ch, &mut chan, 12.0);
        }
    }

    /// Her words, rounded, from the bottom up.
    fn said(ch: &CharacterState) -> Vec<(String, f32)> {
        ch.speech()
            .words
            .iter()
            .map(|(w, a)| (w.clone(), (a * 100.0).round() / 100.0))
            .collect()
    }

    #[test]
    fn she_says_what_she_thinks_about_while_she_decides_and_also_while_the_figure_is_hidden() {
        use crate::chan::schedule::TurnKind;

        let pack = pack_with_one_clip();
        let ctx = Context::default();
        let mut ch = CharacterState::new(&ctx, &[pack.path().to_path_buf()]);
        let mut chan = ChanState::new(None, std::sync::Arc::new(|| {}), 0);
        chan.view = Some(AccountView::default());
        let started = std::time::Instant::now();
        while ch.playing() != Some(ClipId::IdleCalm) {
            assert!(started.elapsed().as_secs() < 20, "the clip was not decoded");
            std::thread::sleep(std::time::Duration::from_millis(5));
            run_frame(&ctx, &mut ch, &mut chan, 1.0);
        }
        assert!(!ch.speech().visible());

        // A routine round in which she reads the market: the tool's words fade in.
        ch.deciding = true;
        ch.topic = Topic {
            tool: Some("mcp__kunlun__get_market".to_string()),
            round: Some(TurnKind::Routine),
            chat: false,
            explaining: false,
        };
        let (delay, _) = run_frame(&ctx, &mut ch, &mut chan, 2.0);
        assert!(ch.speech().fading);
        assert!(
            delay < std::time::Duration::from_millis(1),
            "the fade draws on: {delay:?}"
        );
        run_frame(&ctx, &mut ch, &mut chan, 2.2);
        assert_eq!(ch.speech().alpha, 1.0);
        assert_eq!(said(&ch), [("看行情".to_string(), 1.0)]);
        assert!(!ch.speech().fading, "words that hold ask for no frame of their own");
        // The tool ends: the round's words crossfade in.
        ch.topic.tool = None;
        run_frame(&ctx, &mut ch, &mut chan, 3.0);
        let (_, drawn) = run_input(&ctx, &mut ch, &mut chan, 3.075, Vec::new(), false);
        assert_eq!(said(&ch), [("看行情".to_string(), 0.5), ("例行巡盘".to_string(), 0.5)]);
        assert!(!drawn.is_empty());
        run_frame(&ctx, &mut ch, &mut chan, 3.3);
        assert_eq!(said(&ch), [("例行巡盘".to_string(), 1.0)]);
        // She sets her face: the words stay.
        ch.topic.tool = Some("kunlun express".to_string());
        run_frame(&ctx, &mut ch, &mut chan, 3.5);
        assert_eq!(said(&ch), [("例行巡盘".to_string(), 1.0)]);
        // The thinking ends: the words fade out, then are gone.
        ch.deciding = false;
        run_frame(&ctx, &mut ch, &mut chan, 4.0);
        assert!(ch.speech().visible() && ch.speech().fading);
        run_frame(&ctx, &mut ch, &mut chan, 4.2);
        assert!(!ch.speech().visible());

        // A reply in the chat before its text: the chat's words.
        ch.deciding = true;
        ch.topic = Topic {
            tool: None,
            round: None,
            chat: true,
            explaining: false,
        };
        run_frame(&ctx, &mut ch, &mut chan, 5.0);
        run_frame(&ctx, &mut ch, &mut chan, 5.2);
        assert_eq!(said(&ch), [("想想怎么说".to_string(), 1.0)]);
        // Hidden: the figure is gone at once and her words stay, without asking for frames.
        ch.set_hidden(true);
        for k in 0..4 {
            let (delay, drew) = run_frame(&ctx, &mut ch, &mut chan, 6.0 + f64::from(k) * 0.1);
            assert!(!drew);
            assert_eq!(said(&ch), [("想想怎么说".to_string(), 1.0)]);
            if k >= 2 {
                assert!(delay > std::time::Duration::from_secs(3600), "{delay:?}");
            }
        }
        // They change and go while it is hidden too.
        ch.deciding = false;
        let (delay, _) = run_frame(&ctx, &mut ch, &mut chan, 7.0);
        assert!(
            delay < std::time::Duration::from_millis(1),
            "the fade draws on: {delay:?}"
        );
        run_frame(&ctx, &mut ch, &mut chan, 7.2);
        assert!(!ch.speech().visible());
        // Words held by hand show whatever she does.
        ch.held_words = Some("看量价分布");
        run_frame(&ctx, &mut ch, &mut chan, 8.0);
        run_frame(&ctx, &mut ch, &mut chan, 8.2);
        assert_eq!(said(&ch), [("看量价分布".to_string(), 1.0)]);
    }

    #[test]
    fn a_pack_without_a_complete_set_of_stills_keeps_the_animation() {
        use egui::{Event, LayerId, Pos2, Rect};

        let pack = pack_with_gaze();
        std::fs::remove_file(gaze::still_path(pack.path(), 2, Scale::X1)).unwrap();
        let ctx = Context::default();
        let mut ch = CharacterState::new(&ctx, &[pack.path().to_path_buf()]);
        let mut chan = ChanState::new(None, std::sync::Arc::new(|| {}), 0);
        chan.view = Some(AccountView::default());
        ch.set_chart_area(Some(ChartArea {
            rect: Rect::from_min_max(Pos2::new(200.0, 0.0), Pos2::new(400.0, 500.0)),
            layer: LayerId::background(),
        }));
        let started = std::time::Instant::now();
        while ch.playing() != Some(ClipId::IdleCalm) {
            assert!(started.elapsed().as_secs() < 20, "the clip was not decoded");
            std::thread::sleep(std::time::Duration::from_millis(5));
            run_frame(&ctx, &mut ch, &mut chan, 1.0);
        }
        assert!(matches!(ch.gaze_stills, SetState::Off));
        for (k, events) in [vec![Event::PointerMoved(Pos2::new(300.0, 50.0))], Vec::new()]
            .into_iter()
            .enumerate()
        {
            run_input(&ctx, &mut ch, &mut chan, 2.0 + k as f64, events, false);
            assert_eq!(ch.face(), &FacePlan::default());
        }
    }

    /// The pack of [`pack_with_gaze`] with ten pointing stills at 1x.
    fn pack_with_point() -> tempfile::TempDir {
        let pack = pack_with_gaze();
        std::fs::create_dir(pack.path().join(point::POINT_DIR)).unwrap();
        for band in 1..=point::BANDS {
            let mut still = image::RgbaImage::from_pixel(16, 16, image::Rgba([20 * band, 200, 60, 255]));
            still.put_pixel(0, 0, image::Rgba([0, 0, 0, 0]));
            still.save(point::still_path(pack.path(), band, Scale::X1)).unwrap();
        }
        pack
    }

    /// The character of `pack` with the chart at the right half of the screen, 500 points high:
    /// gaze bands of 100 and pointing bands of 50. Returned once the clips and both sets of stills
    /// are in memory and the calm loop plays.
    fn pointing_character(ctx: &Context, pack: &tempfile::TempDir) -> (CharacterState, ChanState) {
        use egui::{LayerId, Pos2, Rect};

        let mut ch = CharacterState::new(ctx, &[pack.path().to_path_buf()]);
        let mut chan = ChanState::new(None, std::sync::Arc::new(|| {}), 0);
        chan.view = Some(AccountView::default());
        ch.set_chart_area(Some(ChartArea {
            rect: Rect::from_min_max(Pos2::new(200.0, 0.0), Pos2::new(400.0, 500.0)),
            layer: LayerId::background(),
        }));
        let started = std::time::Instant::now();
        while ch.stills(StillSet::Gaze).is_none()
            || ch.stills(StillSet::Point).is_none()
            || ch.cache().len() < 3
            || ch.playing() != Some(ClipId::IdleCalm)
        {
            assert!(
                started.elapsed().as_secs() < 20,
                "the clips and stills were not decoded"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
            run_frame(ctx, &mut ch, &mut chan, 1.0);
        }
        (ch, chan)
    }

    /// A click of `button` at `pos`, pressed at `time` and released 50 ms later, with `cover` an
    /// area over the whole screen; what the frame of the release asked for and drew.
    fn click(
        ctx: &Context,
        ch: &mut CharacterState,
        chan: &mut ChanState,
        button: egui::PointerButton,
        pos: egui::Pos2,
        time: f64,
        cover: bool,
    ) -> (std::time::Duration, Vec<egui::TextureId>) {
        let event = |pressed| egui::Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        run_input(ctx, ch, chan, time, vec![event(true)], cover);
        run_input(ctx, ch, chan, time + 0.05, vec![event(false)], cover)
    }

    fn pics(ch: &CharacterState) -> Vec<Pic> {
        ch.face().layers.iter().map(|l| l.pic).collect()
    }

    #[test]
    fn she_points_at_the_height_of_a_right_click_on_the_chart_for_five_seconds() {
        use egui::{Event, PointerButton, Pos2};
        use Pic::{Animation, Gaze, Point};

        let pack = pack_with_point();
        let ctx = Context::default();
        let (mut ch, mut chan) = pointing_character(&ctx, &pack);
        assert_eq!(ch.stills(StillSet::Point).unwrap().bytes(), 10 * 16 * 16 * 4);
        let pointing = |ch: &CharacterState, band: u8| ch.still(Point(band)).unwrap().id();
        let right = PointerButton::Secondary;

        // The eyes follow the pointer over the second fifth of the chart.
        run_input(
            &ctx,
            &mut ch,
            &mut chan,
            2.0,
            vec![Event::PointerMoved(Pos2::new(300.0, 120.0))],
            false,
        );
        run_frame(&ctx, &mut ch, &mut chan, 2.2);
        assert_eq!(pics(&ch), vec![Gaze(2)]);
        // A right click there is in the third tenth: the hand goes before the eyes.
        let (delay, drawn) = click(&ctx, &mut ch, &mut chan, right, Pos2::new(300.0, 120.0), 3.0, false);
        assert_eq!(pics(&ch), vec![Gaze(2), Point(3)]);
        assert!(
            delay < std::time::Duration::from_millis(1),
            "the crossfade draws on: {delay:?}"
        );
        assert_eq!(drawn.last(), Some(&pointing(&ch, 3)));
        run_frame(&ctx, &mut ch, &mut chan, 3.3);
        assert_eq!(pics(&ch), vec![Point(3)]);
        // egui draws once more after a frame that asked to be drawn again at once.
        let (delay, drawn) = run_input(&ctx, &mut ch, &mut chan, 3.4, Vec::new(), false);
        assert_eq!(drawn, vec![pointing(&ch, 3)], "the pointing still alone");
        assert!(
            delay > std::time::Duration::from_millis(900),
            "far from its end, a held still sleeps the longest: {delay:?}"
        );
        // Shortly before the five seconds are up the wake-up is the end of the pointing.
        let (delay, _) = run_input(&ctx, &mut ch, &mut chan, 7.6, Vec::new(), false);
        assert_eq!(pics(&ch), vec![Point(3)]);
        let ms = delay.as_secs_f64() * 1000.0;
        assert!((ms - 450.0).abs() < 20.0, "{ms} ms");
        // The time is up: back to the eyes, the pointer still being over the chart.
        run_frame(&ctx, &mut ch, &mut chan, 8.06);
        assert_eq!(pics(&ch), vec![Point(3), Gaze(2)]);
        run_frame(&ctx, &mut ch, &mut chan, 8.3);
        assert_eq!(pics(&ch), vec![Gaze(2)]);

        // At the bottom of the chart, then at its top while she still points: she points again, and
        // the five seconds start over.
        click(&ctx, &mut ch, &mut chan, right, Pos2::new(300.0, 480.0), 9.0, false);
        assert_eq!(pics(&ch), vec![Gaze(2), Point(10)]);
        run_frame(&ctx, &mut ch, &mut chan, 9.3);
        assert_eq!(pics(&ch), vec![Point(10)]);
        run_input(
            &ctx,
            &mut ch,
            &mut chan,
            12.0,
            vec![Event::PointerMoved(Pos2::new(300.0, 30.0))],
            false,
        );
        click(&ctx, &mut ch, &mut chan, right, Pos2::new(300.0, 30.0), 12.0, false);
        let mid = ch.face().clone();
        assert_eq!(pics(&ch), vec![Point(10), Point(1)]);
        assert!(mid.fading);
        let (_, drawn) = run_input(&ctx, &mut ch, &mut chan, 12.3, Vec::new(), false);
        assert_eq!(drawn, vec![pointing(&ch, 1)]);
        run_frame(&ctx, &mut ch, &mut chan, 15.0);
        assert_eq!(pics(&ch), vec![Point(1)], "past the first click's five seconds");
        run_frame(&ctx, &mut ch, &mut chan, 17.0);
        assert_eq!(pics(&ch), vec![Point(1)]);
        run_frame(&ctx, &mut ch, &mut chan, 17.1);
        assert_eq!(pics(&ch), vec![Point(1), Gaze(1)]);
        run_frame(&ctx, &mut ch, &mut chan, 17.4);
        // Off the chart: the animation.
        run_input(&ctx, &mut ch, &mut chan, 18.0, vec![Event::PointerGone], false);
        run_frame(&ctx, &mut ch, &mut chan, 18.3);
        assert_eq!(pics(&ch), vec![Animation]);
    }

    #[test]
    fn only_a_right_click_on_the_chart_with_nothing_above_it_points() {
        use egui::{PointerButton, Pos2};
        use Pic::{Animation, Gaze, Point};

        let pack = pack_with_point();
        let ctx = Context::default();
        let (mut ch, mut chan) = pointing_character(&ctx, &pack);
        // A left click on the chart: the eyes, no hand.
        click(
            &ctx,
            &mut ch,
            &mut chan,
            PointerButton::Primary,
            Pos2::new(300.0, 260.0),
            2.0,
            false,
        );
        run_frame(&ctx, &mut ch, &mut chan, 2.3);
        assert_eq!(pics(&ch), vec![Gaze(3)]);
        // A right click left of the chart: nothing at all.
        click(
            &ctx,
            &mut ch,
            &mut chan,
            PointerButton::Secondary,
            Pos2::new(100.0, 260.0),
            3.0,
            false,
        );
        run_frame(&ctx, &mut ch, &mut chan, 3.3);
        assert_eq!(pics(&ch), vec![Animation]);
        assert_eq!(ch.hand.band(), None);
        // A right click on the chart under a window: the window takes it.
        click(
            &ctx,
            &mut ch,
            &mut chan,
            PointerButton::Secondary,
            Pos2::new(300.0, 260.0),
            4.0,
            true,
        );
        run_input(&ctx, &mut ch, &mut chan, 4.3, Vec::new(), true);
        assert_eq!(pics(&ch), vec![Animation]);
        assert_eq!(ch.hand.band(), None);
        // The same click with the window gone points at the sixth tenth.
        run_frame(&ctx, &mut ch, &mut chan, 5.0);
        click(
            &ctx,
            &mut ch,
            &mut chan,
            PointerButton::Secondary,
            Pos2::new(300.0, 260.0),
            5.1,
            false,
        );
        run_frame(&ctx, &mut ch, &mut chan, 5.4);
        assert_eq!(pics(&ch), vec![Point(6)]);
    }

    #[test]
    fn a_right_click_the_chart_holds_for_a_drawing_does_not_make_her_point() {
        use egui::{PointerButton, Pos2};
        use Pic::{Gaze, Point};

        let pack = pack_with_point();
        let ctx = Context::default();
        let (mut ch, mut chan) = pointing_character(&ctx, &pack);
        // The chart took the click as its own: no hand, however the face is.
        ch.chart_holds_click = true;
        click(
            &ctx,
            &mut ch,
            &mut chan,
            PointerButton::Secondary,
            Pos2::new(300.0, 260.0),
            2.0,
            false,
        );
        run_frame(&ctx, &mut ch, &mut chan, 2.3);
        assert_eq!(pics(&ch), vec![Gaze(3)], "the eyes follow the pointer, no hand points");
        assert_eq!(ch.hand.band(), None);
        // The same click once the chart lets it go points at the sixth tenth.
        ch.chart_holds_click = false;
        run_frame(&ctx, &mut ch, &mut chan, 5.0);
        click(
            &ctx,
            &mut ch,
            &mut chan,
            PointerButton::Secondary,
            Pos2::new(300.0, 260.0),
            5.1,
            false,
        );
        run_frame(&ctx, &mut ch, &mut chan, 5.4);
        assert_eq!(pics(&ch), vec![Point(6)]);
    }

    #[test]
    fn an_event_a_round_a_chat_or_a_held_clip_ends_the_pointing_and_it_does_not_come_back() {
        use egui::{PointerButton, Pos2};
        use Pic::{Animation, Gaze, Point};

        let pack = pack_with_point();
        let ctx = Context::default();
        let (mut ch, mut chan) = pointing_character(&ctx, &pack);
        let calm_frame = |ch: &CharacterState, i: usize| ch.cache().get(ClipId::IdleCalm).unwrap().frames[i].id();
        let right = PointerButton::Secondary;
        let at = Pos2::new(300.0, 170.0);

        // A profit while she points: back to the calm loop from its first frame, quickly, and only
        // then the happy clip.
        click(&ctx, &mut ch, &mut chan, right, at, 2.0, false);
        run_frame(&ctx, &mut ch, &mut chan, 2.3);
        assert_eq!(pics(&ch), vec![Point(4)]);
        let mut params = std::mem::take(&mut chan.params);
        ch.apply_event(&mut params, ParamEvent::ProfitExit { r: 0.5 });
        chan.params = params;
        let (_, drawn) = run_input(&ctx, &mut ch, &mut chan, 3.0, Vec::new(), false);
        assert_eq!(pics(&ch), vec![Point(4), Animation]);
        assert_eq!(drawn, vec![ch.still(Point(4)).unwrap().id(), calm_frame(&ch, 0)]);
        assert_eq!(ch.emotion.waiting(), 1, "the event waits for the animation");
        assert_eq!(ch.hand.band(), None, "the pointing is over");
        run_frame(&ctx, &mut ch, &mut chan, 3.1);
        assert_eq!(ch.playing(), Some(ClipId::IdleCalm));
        run_frame(&ctx, &mut ch, &mut chan, 3.2);
        assert_eq!(ch.playing(), Some(ClipId::Happy));
        assert_eq!(pics(&ch), vec![Animation]);
        // The happy clip ends and fades back: the eyes follow the pointer again, the hand does not
        // point again.
        for t in [3.6, 3.9, 4.0, 4.2] {
            run_frame(&ctx, &mut ch, &mut chan, t);
        }
        assert_eq!(pics(&ch), vec![Gaze(2)]);

        // A decision round: back to the calm loop, which goes on to the thinking face.
        click(&ctx, &mut ch, &mut chan, right, at, 5.0, false);
        run_frame(&ctx, &mut ch, &mut chan, 5.3);
        assert_eq!(pics(&ch), vec![Point(4)]);
        ch.deciding = true;
        run_frame(&ctx, &mut ch, &mut chan, 6.0);
        assert_eq!(pics(&ch), vec![Point(4), Animation]);
        assert_eq!(ch.playing(), Some(ClipId::IdleCalm));
        run_frame(&ctx, &mut ch, &mut chan, 6.2);
        assert_eq!(ch.playing(), Some(ClipId::Thinking));
        // A right click while she thinks is dropped.
        click(&ctx, &mut ch, &mut chan, right, at, 6.5, false);
        assert_eq!(pics(&ch), vec![Animation]);
        ch.deciding = false;
        for t in [7.0, 7.5, 7.6, 7.8] {
            run_frame(&ctx, &mut ch, &mut chan, t);
        }
        assert_eq!(pics(&ch), vec![Gaze(2)], "the eyes, not the hand");

        // A chat reply, then a clip held by hand.
        click(&ctx, &mut ch, &mut chan, right, at, 8.0, false);
        run_frame(&ctx, &mut ch, &mut chan, 8.3);
        ch.chatting = true;
        run_frame(&ctx, &mut ch, &mut chan, 9.0);
        assert_eq!(pics(&ch), vec![Point(4), Animation]);
        run_frame(&ctx, &mut ch, &mut chan, 9.2);
        ch.chatting = false;
        for t in [9.5, 9.8, 10.0] {
            run_frame(&ctx, &mut ch, &mut chan, t);
        }
        click(&ctx, &mut ch, &mut chan, right, at, 11.0, false);
        run_frame(&ctx, &mut ch, &mut chan, 11.3);
        assert_eq!(pics(&ch), vec![Point(4)]);
        ch.debug_play(ClipId::Thinking);
        run_frame(&ctx, &mut ch, &mut chan, 12.0);
        assert_eq!(pics(&ch), vec![Point(4), Animation]);
        assert_eq!(ch.hand.band(), None);
        ch.forced = None;
        for t in [12.5, 13.0, 13.5] {
            run_frame(&ctx, &mut ch, &mut chan, t);
        }

        // Hidden while she points: both sets of stills go with the clips, and come back when shown.
        click(&ctx, &mut ch, &mut chan, right, at, 14.0, false);
        run_frame(&ctx, &mut ch, &mut chan, 14.3);
        assert_eq!(pics(&ch), vec![Point(4)]);
        let textures = ctx.tex_manager().read().num_allocated();
        ch.set_hidden(true);
        assert!(ch.stills(StillSet::Point).is_none() && ch.stills(StillSet::Gaze).is_none());
        assert_eq!(ch.hand.band(), None);
        assert_eq!(pics(&ch), vec![Animation]);
        assert_eq!(
            ctx.tex_manager().read().num_allocated(),
            textures - 10 - 5 - 3 * 3,
            "ten pointing stills, five of the eyes and three clips of three frames freed"
        );
        ch.set_hidden(false);
        let started = std::time::Instant::now();
        while ch.stills(StillSet::Point).is_none() {
            assert!(started.elapsed().as_secs() < 20, "the stills were not decoded again");
            std::thread::sleep(std::time::Duration::from_millis(5));
            run_frame(&ctx, &mut ch, &mut chan, 15.0);
        }
    }

    #[test]
    fn a_pack_without_a_complete_set_of_pointing_stills_does_not_point() {
        use egui::{PointerButton, Pos2};

        let pack = pack_with_point();
        std::fs::remove_file(point::still_path(pack.path(), 7, Scale::X1)).unwrap();
        let ctx = Context::default();
        let mut ch = CharacterState::new(&ctx, &[pack.path().to_path_buf()]);
        let mut chan = ChanState::new(None, std::sync::Arc::new(|| {}), 0);
        chan.view = Some(AccountView::default());
        ch.set_chart_area(Some(ChartArea {
            rect: egui::Rect::from_min_max(Pos2::new(200.0, 0.0), Pos2::new(400.0, 500.0)),
            layer: egui::LayerId::background(),
        }));
        let started = std::time::Instant::now();
        while ch.stills(StillSet::Gaze).is_none() || ch.playing() != Some(ClipId::IdleCalm) {
            assert!(started.elapsed().as_secs() < 20, "the clip was not decoded");
            std::thread::sleep(std::time::Duration::from_millis(5));
            run_frame(&ctx, &mut ch, &mut chan, 1.0);
        }
        assert!(matches!(ch.point_stills, SetState::Off));
        click(
            &ctx,
            &mut ch,
            &mut chan,
            PointerButton::Secondary,
            Pos2::new(300.0, 120.0),
            2.0,
            false,
        );
        run_frame(&ctx, &mut ch, &mut chan, 2.3);
        assert_eq!(pics(&ch), vec![Pic::Gaze(2)], "the eyes still follow the pointer");
        assert_eq!(ch.hand.band(), None);
    }

    #[test]
    fn she_points_when_the_program_asks_even_while_she_talks_and_until_it_tells_her_to_stop() {
        use Pic::{Animation, Point};

        let pack = pack_with_point();
        let ctx = Context::default();
        let (mut ch, mut chan) = pointing_character(&ctx, &pack);
        // She is explaining: the face is the talking loop, which keeps every still away.
        ch.chatting = true;
        run_frame(&ctx, &mut ch, &mut chan, 2.0);
        assert_eq!(pics(&ch), vec![Animation]);
        ch.point_at(4);
        run_frame(&ctx, &mut ch, &mut chan, 2.05);
        assert_eq!(
            pics(&ch),
            vec![Animation, Point(4)],
            "the hand fades in over the face she has"
        );
        run_frame(&ctx, &mut ch, &mut chan, 2.4);
        assert_eq!(pics(&ch), vec![Point(4)]);
        // It stays up past the five seconds of a click, talking or not, with no frame asked for.
        let (delay, _) = run_frame(&ctx, &mut ch, &mut chan, 2.05 + point::HOLD_S + 1.0);
        assert!(delay >= std::time::Duration::from_secs(1), "{delay:?}");
        assert_eq!(pics(&ch), vec![Point(4)]);
        ch.chatting = false;
        run_frame(&ctx, &mut ch, &mut chan, 60.0);
        assert_eq!(pics(&ch), vec![Point(4)]);
        // Another band: from one still to the other, not through the face.
        ch.point_at(9);
        run_frame(&ctx, &mut ch, &mut chan, 60.1);
        assert_eq!(pics(&ch), vec![Point(4), Point(9)]);
        run_frame(&ctx, &mut ch, &mut chan, 60.4);
        assert_eq!(pics(&ch), vec![Point(9)]);
        // Told to stop, the face comes back.
        ch.stop_pointing();
        run_frame(&ctx, &mut ch, &mut chan, 60.5);
        assert_eq!(pics(&ch), vec![Point(9), Animation]);
        run_frame(&ctx, &mut ch, &mut chan, 60.8);
        assert_eq!(pics(&ch), vec![Animation]);
        assert_eq!(ch.hand.band(), None);
    }

    #[test]
    fn she_does_not_point_before_the_animation_is_on() {
        let pack = pack_with_point();
        let ctx = Context::default();
        let mut ch = CharacterState::new(&ctx, &[pack.path().to_path_buf()]);
        let mut chan = ChanState::new(None, std::sync::Arc::new(|| {}), 0);
        chan.view = Some(AccountView::default());
        let started = std::time::Instant::now();
        // Asked every frame from the first, the hand comes up once there is a face under it.
        loop {
            let on = ch.playing().is_some();
            ch.point_at(3);
            run_frame(&ctx, &mut ch, &mut chan, 1.0);
            if ch.pointing_at().is_some() {
                assert!(on, "a still over no animation");
                break;
            }
            assert!(started.elapsed().as_secs() < 20, "the hand never came up");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    #[test]
    fn a_pointing_the_program_asks_for_is_dropped_without_a_word_when_it_cannot_be_shown() {
        use Pic::Animation;

        // A pack with no pointing stills.
        let pack = pack_with_gaze();
        let ctx = Context::default();
        let mut ch = CharacterState::new(&ctx, &[pack.path().to_path_buf()]);
        let mut chan = ChanState::new(None, std::sync::Arc::new(|| {}), 0);
        chan.view = Some(AccountView::default());
        let started = std::time::Instant::now();
        while ch.stills(StillSet::Gaze).is_none() || ch.playing() != Some(ClipId::IdleCalm) {
            assert!(started.elapsed().as_secs() < 20, "the clip was not decoded");
            std::thread::sleep(std::time::Duration::from_millis(5));
            run_frame(&ctx, &mut ch, &mut chan, 1.0);
        }
        ch.chatting = true;
        ch.point_at(3);
        run_frame(&ctx, &mut ch, &mut chan, 2.0);
        assert_eq!(pics(&ch), vec![Animation]);
        assert_eq!(ch.hand.band(), None);
        // A hidden figure shows nothing, and a clip held by hand keeps its place.
        let pack = pack_with_point();
        let (mut ch, mut chan) = pointing_character(&ctx, &pack);
        ch.set_hidden(true);
        ch.point_at(3);
        assert_eq!(ch.hand.band(), None);
        ch.set_hidden(false);
        ch.forced = Some(ClipId::IdleTense);
        ch.point_at(3);
        assert_eq!(ch.hand.band(), None);
        run_frame(&ctx, &mut ch, &mut chan, 3.0);
        assert!(ch.hand.band().is_none());
    }

    #[test]
    fn the_thinking_face_is_held_for_a_few_seconds_over_talking_and_not_on_a_hidden_figure() {
        let pack = pack_with_one_clip();
        let ctx = Context::default();
        let mut ch = CharacterState::new(&ctx, &[pack.path().to_path_buf()]);
        let mut chan = ChanState::new(None, std::sync::Arc::new(|| {}), 0);
        run_frame(&ctx, &mut ch, &mut chan, 10.0);
        ch.chatting = true;
        let plain = ch.inputs(50.0);
        assert!(plain.chatting && !plain.deciding);
        ch.hold_thinking();
        let held = ch.inputs(50.0);
        assert!(held.deciding && !held.chatting, "thinking goes before talking");
        run_frame(&ctx, &mut ch, &mut chan, 10.0 + THINKING_HOLD_S - 0.1);
        assert!(ch.inputs(50.0).deciding);
        run_frame(&ctx, &mut ch, &mut chan, 10.0 + THINKING_HOLD_S + 0.1);
        assert_eq!(ch.inputs(50.0), plain, "after the hold she talks again");
        ch.set_hidden(true);
        ch.hold_thinking();
        assert_eq!(ch.inputs(50.0), plain);
    }
}
