//! The drawings of the chart: lines, rectangles, texts and arrows the player and she put on it.
//!
//! [`DrawingStore`] is the one place that knows what exists. Everything that wants to change a
//! drawing, the pointer on the chart, the lists and dialogs, her tools, makes a [`DrawingCommand`]
//! and hands it to [`DrawingStore::apply`] with the [`Actor`] that asks, so that the rules (ids,
//! names, limits, locks, the trash) are written once. The chart itself belongs to the trading App,
//! which only draws what it is given and reports what the pointer did as events; [`DrawingStore::on_event`]
//! turns those into commands, and [`DrawingStore::chart_objects`] is the list the window gives the
//! chart back whenever [`DrawingStore::revision`] changed.
//!
//! The store also holds what the drawing panels share with the chart: the tool picked and the
//! selected drawing, and the requests the pointer makes of the panels (a double click asks for a
//! drawing's properties, a right click for its menu) until they are taken. The colour the player
//! chose for what they draw next (the pen) is kept with the drawings; what she draws does not use it.
//!
//! A drawing is placed by absolute times and prices ([`Geometry`]); the store keeps the geometry and
//! style the chart uses, so that nothing converts between two copies of them. A deleted drawing goes
//! to the trash and comes back with [`DrawingCommand::UndoDelete`]; both are a matter of one symbol,
//! which keeps its own last [`TRASH_MAX`] and brings back its own last one. The
//! store is kept in the account's working folder with its trash (see [`super::drawings_file`]); it
//! counts as changed from the first change after it was read or written, until it is written.
//!
//! A locked drawing is the player's to protect: her commands are refused, and so are the player's
//! own edits except the two that do not change the drawing, unlocking it and hiding or showing it.

use kunlun_client::Price;
use kunlun_trading_app::model::chart::tick_price;
use kunlun_trading_app::model::chart_objects::{
    price_value, Anchor, ArrowDir, ChartObject, DrawTool, Geometry, ObjectEvent, ObjectId, ObjectKind, ObjectStyle,
    MAX_WIDTH,
};
use kunlun_trading_app::model::input::CNA_PRICE_SCALE;
use kunlun_trading_app::ui::chart_objects::{default_style, new_style};
use serde::{Deserialize, Serialize};

use crate::i18n::ZH;

/// Most drawings of one symbol.
pub const MAX_PER_SYMBOL: usize = 200;
/// Most drawings of the account.
pub const MAX_PER_ACCOUNT: usize = 2_000;
/// Most drawings of one symbol that she made outside a group.
pub const MAX_CHAN_PER_SYMBOL: usize = 50;
/// Most deleted drawings of one symbol kept for undo; the oldest go first.
pub const TRASH_MAX: usize = 20;
/// Longest name, in characters.
pub const NAME_MAX: usize = 40;
/// Longest description, in characters.
pub const DESCRIPTION_MAX: usize = 200;
/// Longest text of a text drawing, in characters.
pub const TEXT_MAX: usize = 200;
/// Smallest and largest letters of a text drawing.
pub const TEXT_SIZES: (u8, u8) = (10, 32);
/// How many 5-minute slots to the right a copy of a drawing is set.
const COPY_SLOTS: i64 = 6;
/// How far up, as a share of its price, a copy of a drawing is set.
const COPY_STEP: f64 = 0.002;

/// Who made a drawing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    /// The player
    Player,
    /// She
    Chan,
}

/// Who asks for a change: decides the origin of what is made and what may be touched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Actor {
    /// The player, with the pointer, the lists and the dialogs
    Player,
    /// She, with her tools
    Chan,
}

impl Actor {
    /// The origin of what the actor makes.
    pub fn origin(self) -> Origin {
        match self {
            Actor::Player => Origin::Player,
            Actor::Chan => Origin::Chan,
        }
    }
}

/// One drawing.
#[derive(Debug, Clone, PartialEq)]
pub struct Drawing {
    /// The account's number of it, never used again
    pub id: u64,
    /// The symbol whose chart shows it
    pub symbol: String,
    /// Its name, unique among the drawings of its symbol
    pub name: String,
    /// What the maker wrote about it
    pub description: String,
    /// Whether the description is drawn on the chart
    pub show_description: bool,
    /// Who made it
    pub origin: Origin,
    /// When it was made, in microseconds
    pub created_us: u64,
    /// When it last changed, in microseconds
    pub updated_us: u64,
    /// Its shape and points
    pub shape: Geometry,
    /// Its look
    pub style: ObjectStyle,
    /// Whether a horizontal line has its price in a box on the price axis
    pub show_price: bool,
    /// A locked drawing cannot be picked or dragged on the chart, and she cannot change it
    pub locked: bool,
    /// A hidden drawing is not drawn
    pub hidden: bool,
    /// The group it belongs to: the time of the chat reply an explanation was given for. A grouped
    /// drawing does not count against her limit per symbol and is taken off the chart and put back
    /// with its group.
    pub group: Option<u64>,
}

impl Drawing {
    /// What the chart is given for it.
    pub fn chart_object(&self) -> ChartObject {
        ChartObject {
            id: self.id,
            symbol: self.symbol.clone(),
            geometry: self.shape.clone(),
            style: self.style,
            label: Some(self.description.clone()).filter(|d| self.show_description && !d.is_empty()),
            show_price: self.show_price,
            selectable: !self.locked,
        }
    }
}

/// A deleted drawing kept for undo.
#[derive(Debug, Clone, PartialEq)]
pub struct Trashed {
    /// When it was deleted, in microseconds
    pub deleted_us: u64,
    /// Who deleted it
    pub by: Origin,
    /// The drawing as it was
    pub drawing: Drawing,
}

/// What an update changes; a field left `None` stays as it is.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DrawingPatch {
    /// The new name
    pub name: Option<String>,
    /// The new description
    pub description: Option<String>,
    /// Whether the description is drawn
    pub show_description: Option<bool>,
    /// The new points; the kind of the drawing cannot change
    pub shape: Option<Geometry>,
    /// The new look
    pub style: Option<ObjectStyle>,
    /// Whether a horizontal line has its price on the axis
    pub show_price: Option<bool>,
    /// Lock or unlock; only the player may
    pub locked: Option<bool>,
    /// Hide or show
    pub hidden: Option<bool>,
}

impl DrawingPatch {
    /// Whether the patch changes nothing but the lock and the hiding, which leave the drawing as it
    /// is.
    fn only_toggles(&self) -> bool {
        self.name.is_none()
            && self.description.is_none()
            && self.show_description.is_none()
            && self.shape.is_none()
            && self.style.is_none()
            && self.show_price.is_none()
    }
}

/// A change or a question about the drawings.
#[derive(Debug, Clone, PartialEq)]
pub enum DrawingCommand {
    /// A new drawing; a name, a description, a style and the price box default when not given
    Create {
        /// The symbol
        symbol: String,
        /// Its shape and points
        shape: Geometry,
        /// Its look; the look of the tool that draws such a shape by default
        style: Option<ObjectStyle>,
        /// Whether a horizontal line has its price on the axis; on by default
        show_price: Option<bool>,
        /// Its name; the kind and a number by default
        name: Option<String>,
        /// A description
        description: Option<String>,
    },
    /// Changes a drawing; `base_updated_us` is the time of the change the sender saw last, and a
    /// drawing that changed since is refused
    Update {
        /// The drawing
        id: u64,
        /// What changes
        patch: DrawingPatch,
        /// The `updated_us` the sender knew
        base_updated_us: Option<u64>,
    },
    /// Deletes a drawing into the trash
    Delete {
        /// The drawing
        id: u64,
    },
    /// Brings back the drawing of a symbol deleted last
    UndoDelete {
        /// The symbol
        symbol: String,
    },
    /// Removes a drawing just made, for good: a text whose dialog was cancelled
    Discard {
        /// The drawing
        id: u64,
    },
    /// The drawings that fit, newest first
    List {
        /// Only this symbol
        symbol: Option<String>,
        /// Only this maker
        origin: Option<Origin>,
        /// Only this kind
        kind: Option<ObjectKind>,
    },
    /// One drawing
    Get {
        /// The drawing
        id: u64,
    },
}

/// What a command did.
#[derive(Debug, Clone, PartialEq)]
pub enum Applied {
    /// A drawing was made
    Created {
        /// Its id
        id: u64,
        /// Its name
        name: String,
        /// What was adjusted on the way
        notes: Vec<String>,
    },
    /// A drawing changed
    Updated {
        /// What was adjusted on the way
        notes: Vec<String>,
    },
    /// A drawing went to the trash
    Deleted,
    /// A drawing came back
    Restored {
        /// Its id
        id: u64,
    },
    /// A drawing was removed for good
    Discarded,
    /// The drawings asked for
    Listed(Vec<Drawing>),
    /// The drawing asked for
    Got(Drawing),
}

/// Why a command was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrawingError {
    /// There is no such drawing
    NotFound,
    /// The drawing is locked and she asked
    Locked,
    /// The symbol has [`MAX_PER_SYMBOL`] drawings
    LimitReached,
    /// She made [`MAX_CHAN_PER_SYMBOL`] drawings of the symbol
    ChanLimitReached,
    /// The account has [`MAX_PER_ACCOUNT`] drawings
    AccountLimitReached,
    /// The symbol is not six digits
    BadSymbol,
    /// A price is not a positive number
    BadPrice,
    /// The new points are of another kind than the drawing
    BadShape,
    /// The name is empty
    EmptyName,
    /// A name, a description or a text is longer than allowed
    TooLong,
    /// Another drawing of the symbol has the name
    NameTaken,
    /// The drawing changed since the sender saw it
    Stale,
    /// No account is open
    NotLoggedIn,
    /// The trash holds no drawing of the symbol
    NothingToUndo,
}

impl DrawingError {
    /// What to tell the player.
    pub fn text(self) -> &'static str {
        match self {
            DrawingError::NotFound => ZH.drawing_err_not_found,
            DrawingError::Locked => ZH.drawing_err_locked,
            DrawingError::LimitReached => ZH.drawing_err_limit,
            DrawingError::ChanLimitReached => ZH.drawing_err_chan_limit,
            DrawingError::AccountLimitReached => ZH.drawing_err_account_limit,
            DrawingError::BadSymbol => ZH.drawing_err_bad_symbol,
            DrawingError::BadPrice => ZH.drawing_err_bad_price,
            DrawingError::BadShape => ZH.drawing_err_bad_shape,
            DrawingError::EmptyName => ZH.drawing_err_empty_name,
            DrawingError::TooLong => ZH.drawing_err_too_long,
            DrawingError::NameTaken => ZH.drawing_err_name_taken,
            DrawingError::Stale => ZH.drawing_err_stale,
            DrawingError::NotLoggedIn => ZH.drawing_err_not_logged_in,
            DrawingError::NothingToUndo => ZH.drawing_err_nothing_to_undo,
        }
    }
}

/// What the pointer asks of the panels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Request {
    /// The player double clicked a drawing: show its properties
    Properties(u64),
    /// The player drew a text: show its properties with the words to be typed. A text left
    /// untouched is not kept
    NewText(u64),
    /// The player right clicked a drawing: show its menu at this point of the window
    Menu {
        /// The drawing
        id: u64,
        /// Where, in screen points
        at: (f32, f32),
    },
}

/// How many drawings the player made, changed and deleted, counted until the count is cleared.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ChangeCount {
    /// Drawings made (or brought back)
    pub added: u32,
    /// Drawings changed
    pub changed: u32,
    /// Drawings deleted
    pub deleted: u32,
}

impl ChangeCount {
    /// Whether nothing was counted.
    pub fn is_empty(&self) -> bool {
        *self == ChangeCount::default()
    }
}

/// A drawing made for a group: the explanation of a chat reply draws these.
#[derive(Debug, Clone, PartialEq)]
pub struct GroupedDrawing {
    /// The symbol
    pub symbol: String,
    /// Its shape and points
    pub shape: Geometry,
    /// Its look
    pub style: ObjectStyle,
    /// Whether a horizontal line has its price on the axis
    pub show_price: bool,
    /// The name it is asked to have; it is shown on the chart as well, and a number is added when
    /// the symbol already has a drawing of that name
    pub name: String,
}

/// The drawings of the account and what the panels and the chart share about them.
#[derive(Debug, Clone, Default)]
pub struct DrawingStore {
    drawings: Vec<Drawing>,
    trash: Vec<Trashed>,
    next_id: u64,
    next_number: Numbers,
    revision: u64,
    bound: bool,
    dirty: bool,
    selected: Option<u64>,
    tool: Option<DrawTool>,
    pen: Option<[u8; 3]>,
    requests: Vec<Request>,
    hide_all: bool,
    player_changes: ChangeCount,
}

/// The last of the numbering of names, one for each kind.
type Numbers = [u32; 6];

/// The slot of `kind` in the numbering of names.
fn slot(kind: ObjectKind) -> usize {
    match kind {
        ObjectKind::HLine => 0,
        ObjectKind::VLine => 1,
        ObjectKind::Trend => 2,
        ObjectKind::Rect => 3,
        ObjectKind::Text => 4,
        ObjectKind::Arrow => 5,
    }
}

/// The word that names a drawing of `kind`.
pub fn kind_name(kind: ObjectKind) -> &'static str {
    match kind {
        ObjectKind::HLine => ZH.draw_tool_hline,
        ObjectKind::VLine => ZH.draw_tool_vline,
        ObjectKind::Trend => ZH.draw_tool_trend,
        ObjectKind::Rect => ZH.draw_tool_rect,
        ObjectKind::Text => ZH.draw_tool_text,
        ObjectKind::Arrow => ZH.draw_tool_arrow,
    }
}

/// The word for the way an arrow points.
pub fn dir_name(dir: ArrowDir) -> &'static str {
    match dir {
        ArrowDir::Up => ZH.draw_arrow_up,
        ArrowDir::Down => ZH.draw_arrow_down,
        ArrowDir::Left => ZH.draw_arrow_left,
        ArrowDir::Right => ZH.draw_arrow_right,
    }
}

/// The tool whose look a new drawing of `shape` gets.
fn tool_of(shape: &Geometry) -> DrawTool {
    match shape {
        Geometry::HLine { .. } => DrawTool::HLine,
        Geometry::VLine { .. } => DrawTool::VLine,
        Geometry::Trend { .. } => DrawTool::Trend,
        Geometry::Rect { .. } => DrawTool::Rect,
        Geometry::Text { .. } => DrawTool::Text,
        Geometry::Arrow { dir, .. } => DrawTool::Arrow(*dir),
    }
}

/// Whether `s` is an A-share code: six digits.
fn is_symbol(s: &str) -> bool {
    s.len() == 6 && s.bytes().all(|b| b.is_ascii_digit())
}

/// `p` as an A-share price (two decimals); a price that is not positive is refused, and a note says
/// when it was rounded.
fn tidy_price(p: Price, notes: &mut Vec<String>) -> Result<Price, DrawingError> {
    let value = price_value(p);
    if !value.is_finite() || value <= 0.0 {
        return Err(DrawingError::BadPrice);
    }
    let tidy = tick_price(value, CNA_PRICE_SCALE).ok_or(DrawingError::BadPrice)?;
    if (price_value(tidy) - value).abs() > 1e-9 && !notes.iter().any(|n| n == ZH.drawing_note_rounded) {
        notes.push(ZH.drawing_note_rounded.to_string());
    }
    Ok(tidy)
}

/// A point with its price tidied.
fn tidy_anchor(a: Anchor, notes: &mut Vec<String>) -> Result<Anchor, DrawingError> {
    Ok(Anchor {
        time_us: a.time_us,
        price: tidy_price(a.price, notes)?,
    })
}

/// `shape` with its prices tidied and its text and size kept in bounds.
pub(super) fn tidy_shape(shape: Geometry, notes: &mut Vec<String>) -> Result<Geometry, DrawingError> {
    Ok(match shape {
        Geometry::HLine { price } => Geometry::HLine {
            price: tidy_price(price, notes)?,
        },
        Geometry::VLine { time_us } => Geometry::VLine { time_us },
        Geometry::Trend {
            a,
            b,
            ray_left,
            ray_right,
        } => Geometry::Trend {
            a: tidy_anchor(a, notes)?,
            b: tidy_anchor(b, notes)?,
            ray_left,
            ray_right,
        },
        Geometry::Rect { a, b } => Geometry::Rect {
            a: tidy_anchor(a, notes)?,
            b: tidy_anchor(b, notes)?,
        },
        Geometry::Text {
            at,
            text,
            size,
            align,
            boxed,
        } => {
            if text.chars().count() > TEXT_MAX {
                return Err(DrawingError::TooLong);
            }
            Geometry::Text {
                at: tidy_anchor(at, notes)?,
                text,
                size: size.clamp(TEXT_SIZES.0, TEXT_SIZES.1),
                align,
                boxed,
            }
        }
        Geometry::Arrow { at, dir } => Geometry::Arrow {
            at: tidy_anchor(at, notes)?,
            dir,
        },
    })
}

/// Leaves of each symbol's deleted drawings the last [`TRASH_MAX`].
pub(super) fn trim_trash(trash: &mut Vec<Trashed>) {
    let mut kept: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
    trash.reverse();
    trash.retain(|t| {
        let n = kept.entry(t.drawing.symbol.clone()).or_default();
        *n += 1;
        *n <= TRASH_MAX
    });
    trash.reverse();
}

/// `style` with its width kept in bounds.
fn tidy_style(mut style: ObjectStyle) -> ObjectStyle {
    style.width = style.width.clamp(1, MAX_WIDTH);
    style
}

impl DrawingStore {
    /// Opens the store for an account (`true`) or closes it (`false`); what the last account had
    /// goes, the tool and the selection with it.
    pub fn reset(&mut self, bound: bool) {
        *self = DrawingStore {
            revision: self.revision + 1,
            bound,
            ..DrawingStore::default()
        };
    }

    /// Whether an account is open.
    pub fn is_bound(&self) -> bool {
        self.bound
    }

    /// Counts the changes of the drawings (not of the tool or the selection), so that a window can
    /// tell whether the chart holds what the store has.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Every drawing, the oldest first.
    pub fn drawings(&self) -> &[Drawing] {
        &self.drawings
    }

    /// The drawing with `id`.
    pub fn get(&self, id: u64) -> Option<&Drawing> {
        self.drawings.iter().find(|d| d.id == id)
    }

    /// The deleted drawings kept for undo, the oldest first.
    pub fn trash(&self) -> &[Trashed] {
        &self.trash
    }

    /// The selected drawing.
    pub fn selected(&self) -> Option<u64> {
        self.selected
    }

    /// Selects a drawing, or none. A drawing that does not exist cannot be selected.
    pub fn select(&mut self, id: Option<u64>) {
        self.selected = id.filter(|id| self.get(*id).is_some());
    }

    /// The tool picked on the strip.
    pub fn tool(&self) -> Option<DrawTool> {
        self.tool
    }

    /// Picks a tool, or none (the pointer).
    pub fn set_tool(&mut self, tool: Option<DrawTool>) {
        self.tool = tool;
    }

    /// The colour (RGB) the player chose for what they draw next; `None` is the colour of each tool.
    pub fn pen(&self) -> Option<[u8; 3]> {
        self.pen
    }

    /// Chooses the colour of what the player draws next, or the colour of each tool with `None`. The
    /// drawings that exist keep theirs; the choice is kept with them.
    pub fn set_pen(&mut self, pen: Option<[u8; 3]>) {
        if self.pen != pen {
            self.pen = pen;
            self.dirty = true;
        }
    }

    /// Whether the chart is given no drawing at all; the drawings themselves stay as they are.
    pub fn hide_all(&self) -> bool {
        self.hide_all
    }

    /// Hides every drawing from the chart, or shows them again as they are.
    pub fn set_hide_all(&mut self, on: bool) {
        if self.hide_all != on {
            self.hide_all = on;
            self.revision += 1;
        }
    }

    /// What the player made, changed and deleted since the count was last cleared.
    pub fn player_changes(&self) -> ChangeCount {
        self.player_changes
    }

    /// Starts the count of the player's changes again.
    pub fn forget_player_changes(&mut self) {
        self.player_changes = ChangeCount::default();
    }

    /// Takes the requests the pointer made of the panels since the last call, oldest first.
    pub fn take_requests(&mut self) -> Vec<Request> {
        std::mem::take(&mut self.requests)
    }

    /// What the chart is given: the drawings that are not hidden (none while all are), the oldest
    /// first so that the newest are drawn over them.
    pub fn chart_objects(&self) -> Vec<ChartObject> {
        self.chart_objects_stressed(&[])
    }

    /// Like [`DrawingStore::chart_objects`], with the drawings of `stressed` (by id) one step wider
    /// than they are: a look for the chart alone, which the store does not keep.
    pub fn chart_objects_stressed(&self, stressed: &[u64]) -> Vec<ChartObject> {
        self.drawings
            .iter()
            .filter(|d| !d.hidden && !self.hide_all)
            .map(|d| {
                let mut object = d.chart_object();
                if stressed.contains(&d.id) {
                    object.style.width = object.style.width.saturating_add(1).min(MAX_WIDTH);
                }
                object
            })
            .collect()
    }

    fn changed(&mut self) {
        self.revision += 1;
        self.dirty = true;
    }

    /// Whether the drawings, the trash or the pen changed since the store was read or written.
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Notes that what the store holds is written.
    pub fn mark_saved(&mut self) {
        self.dirty = false;
    }

    /// The last id handed out.
    pub(super) fn next_id(&self) -> u64 {
        self.next_id
    }

    /// The last number of each kind handed out in a name.
    pub(super) fn numbers(&self) -> Numbers {
        self.next_number
    }

    /// A store of what a file held, the last id and the last numbers handed out among it; it is not
    /// open.
    pub(super) fn loaded(
        (drawings, trash): (Vec<Drawing>, Vec<Trashed>),
        (next_id, next_number): (u64, Numbers),
        pen: Option<[u8; 3]>,
    ) -> Self {
        DrawingStore {
            drawings,
            trash,
            next_id,
            next_number,
            pen,
            ..DrawingStore::default()
        }
    }

    /// Puts what a file held in the place of what the open store has; the store stays open, counts
    /// as unchanged, and the chart is given the drawings again.
    pub fn restore(&mut self, loaded: DrawingStore) {
        *self = DrawingStore {
            drawings: loaded.drawings,
            trash: loaded.trash,
            next_id: loaded.next_id,
            next_number: loaded.next_number,
            pen: loaded.pen,
            revision: self.revision + 1,
            bound: self.bound,
            ..DrawingStore::default()
        };
    }

    /// The command the player's pointer made on the chart means, if it is one: a drawing made (in the
    /// colour of the pen), or moved or reshaped.
    pub fn from_event(&self, event: &ObjectEvent) -> Option<DrawingCommand> {
        match event {
            ObjectEvent::Created { tool, symbol, geometry } => {
                let mut shape = geometry.clone();
                if let Geometry::Text { text, .. } = &mut shape {
                    if text.is_empty() {
                        *text = ZH.draw_tool_text.to_string();
                    }
                }
                Some(DrawingCommand::Create {
                    symbol: symbol.clone(),
                    shape,
                    style: Some(new_style(*tool, self.pen)),
                    show_price: Some(true),
                    name: None,
                    description: None,
                })
            }
            ObjectEvent::Changed { id, geometry } => Some(DrawingCommand::Update {
                id: *id,
                patch: DrawingPatch {
                    shape: Some(geometry.clone()),
                    ..DrawingPatch::default()
                },
                base_updated_us: None,
            }),
            _ => None,
        }
    }

    /// Takes what the pointer did on the chart: a drawing made or changed is applied for the
    /// player and a new one is selected; the selection and the end of the tool are kept; a double
    /// or right click becomes a [`Request`] for the panels.
    pub fn on_event(&mut self, event: ObjectEvent, now_us: u64) -> Result<(), DrawingError> {
        match &event {
            ObjectEvent::Selected(id) => self.select(*id),
            ObjectEvent::ToolDone => self.tool = None,
            ObjectEvent::OpenProperties { id } => self.requests.push(Request::Properties(*id)),
            ObjectEvent::ContextMenu { id, at } => self.requests.push(Request::Menu { id: *id, at: *at }),
            ObjectEvent::Created { .. } | ObjectEvent::Changed { .. } => {
                if let Some(cmd) = self.from_event(&event) {
                    if let Applied::Created { id, .. } = self.apply(cmd, Actor::Player, now_us)? {
                        self.selected = Some(id);
                        if matches!(
                            &event,
                            ObjectEvent::Created {
                                tool: DrawTool::Text,
                                ..
                            }
                        ) {
                            self.requests.push(Request::NewText(id));
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// Does what `cmd` asks for `actor` at `now_us`.
    pub fn apply(&mut self, cmd: DrawingCommand, actor: Actor, now_us: u64) -> Result<Applied, DrawingError> {
        if !self.bound {
            return Err(DrawingError::NotLoggedIn);
        }
        let before = self.revision;
        let done = self.run(cmd, actor, now_us)?;
        if actor == Actor::Player {
            self.count_player(&done, self.revision != before);
        }
        Ok(done)
    }

    /// Counts what the player did for [`DrawingStore::take_player_changes`]; `moved` tells whether
    /// the store changed at all.
    fn count_player(&mut self, done: &Applied, moved: bool) {
        let n = &mut self.player_changes;
        match done {
            Applied::Created { .. } | Applied::Restored { .. } => n.added += 1,
            Applied::Updated { .. } if moved => n.changed += 1,
            Applied::Deleted => n.deleted += 1,
            Applied::Discarded => n.added = n.added.saturating_sub(1),
            _ => {}
        }
    }

    fn run(&mut self, cmd: DrawingCommand, actor: Actor, now_us: u64) -> Result<Applied, DrawingError> {
        match cmd {
            DrawingCommand::Create {
                symbol,
                shape,
                style,
                show_price,
                name,
                description,
            } => self.create(
                actor,
                now_us,
                (symbol, shape, style, show_price),
                (name, description),
                None,
            ),
            DrawingCommand::Update {
                id,
                patch,
                base_updated_us,
            } => self.update(actor, now_us, id, patch, base_updated_us),
            DrawingCommand::Delete { id } => self.delete(actor, now_us, id),
            DrawingCommand::UndoDelete { symbol } => self.undo_delete(&symbol),
            DrawingCommand::Discard { id } => {
                let at = self.position(id)?;
                self.drawings.remove(at);
                self.forget(id);
                self.changed();
                Ok(Applied::Discarded)
            }
            DrawingCommand::List { symbol, origin, kind } => {
                let mut found: Vec<Drawing> = self
                    .drawings
                    .iter()
                    .filter(|d| symbol.as_ref().is_none_or(|s| &d.symbol == s))
                    .filter(|d| origin.is_none_or(|o| d.origin == o))
                    .filter(|d| kind.is_none_or(|k| d.shape.kind() == k))
                    .cloned()
                    .collect();
                found.reverse();
                Ok(Applied::Listed(found))
            }
            DrawingCommand::Get { id } => Ok(Applied::Got(self.get(id).ok_or(DrawingError::NotFound)?.clone())),
        }
    }

    fn position(&self, id: u64) -> Result<usize, DrawingError> {
        self.drawings
            .iter()
            .position(|d| d.id == id)
            .ok_or(DrawingError::NotFound)
    }

    /// Lets go of the selection when it is `id`.
    fn forget(&mut self, id: u64) {
        if self.selected == Some(id) {
            self.selected = None;
        }
    }

    /// Whether `name` is taken among the drawings of `symbol`, `except` one of them.
    fn name_taken(&self, symbol: &str, name: &str, except: Option<u64>) -> bool {
        self.drawings
            .iter()
            .any(|d| d.symbol == symbol && d.name == name && Some(d.id) != except)
    }

    /// The next free name of a drawing of `kind` of `symbol`: the kind's word and a number.
    fn next_name(&mut self, symbol: &str, kind: ObjectKind) -> String {
        loop {
            self.next_number[slot(kind)] += 1;
            let name = format!("{} {}", kind_name(kind), self.next_number[slot(kind)]);
            if !self.name_taken(symbol, &name, None) {
                return name;
            }
        }
    }

    fn create(
        &mut self,
        actor: Actor,
        now_us: u64,
        (symbol, shape, style, show_price): (String, Geometry, Option<ObjectStyle>, Option<bool>),
        (name, description): (Option<String>, Option<String>),
        group: Option<u64>,
    ) -> Result<Applied, DrawingError> {
        if !is_symbol(&symbol) {
            return Err(DrawingError::BadSymbol);
        }
        if self.drawings.len() >= MAX_PER_ACCOUNT {
            return Err(DrawingError::AccountLimitReached);
        }
        let of_symbol = self.drawings.iter().filter(|d| d.symbol == symbol);
        if of_symbol.clone().count() >= MAX_PER_SYMBOL {
            return Err(DrawingError::LimitReached);
        }
        if actor == Actor::Chan
            && group.is_none()
            && of_symbol
                .filter(|d| d.origin == Origin::Chan && d.group.is_none())
                .count()
                >= MAX_CHAN_PER_SYMBOL
        {
            return Err(DrawingError::ChanLimitReached);
        }
        let description = description.unwrap_or_default();
        if description.chars().count() > DESCRIPTION_MAX {
            return Err(DrawingError::TooLong);
        }
        let name = match name.map(|n| n.trim().to_string()) {
            Some(name) if name.is_empty() => return Err(DrawingError::EmptyName),
            Some(name) if name.chars().count() > NAME_MAX => return Err(DrawingError::TooLong),
            Some(name) if self.name_taken(&symbol, &name, None) => return Err(DrawingError::NameTaken),
            other => other,
        };
        let mut notes = Vec::new();
        let shape = tidy_shape(shape, &mut notes)?;
        let kind = shape.kind();
        let style = tidy_style(style.unwrap_or_else(|| default_style(tool_of(&shape))));
        let name = match name {
            Some(name) => name,
            None => self.next_name(&symbol, kind),
        };
        self.next_id += 1;
        let id = self.next_id;
        self.drawings.push(Drawing {
            id,
            symbol,
            name: name.clone(),
            description,
            show_description: false,
            origin: actor.origin(),
            created_us: now_us,
            updated_us: now_us,
            shape,
            style,
            show_price: show_price.unwrap_or(true),
            locked: false,
            hidden: false,
            group,
        });
        self.changed();
        Ok(Applied::Created { id, name, notes })
    }

    fn update(
        &mut self,
        actor: Actor,
        now_us: u64,
        id: u64,
        patch: DrawingPatch,
        base_updated_us: Option<u64>,
    ) -> Result<Applied, DrawingError> {
        let at = self.position(id)?;
        let current = self.drawings[at].clone();
        if current.locked && (actor == Actor::Chan || !patch.only_toggles()) {
            return Err(DrawingError::Locked);
        }
        if base_updated_us.is_some_and(|base| base != current.updated_us) {
            return Err(DrawingError::Stale);
        }
        let mut next = current;
        let mut notes = Vec::new();
        if let Some(name) = patch.name {
            let name = name.trim().to_string();
            if name.is_empty() {
                return Err(DrawingError::EmptyName);
            }
            if name.chars().count() > NAME_MAX {
                return Err(DrawingError::TooLong);
            }
            if self.name_taken(&next.symbol, &name, Some(id)) {
                return Err(DrawingError::NameTaken);
            }
            next.name = name;
        }
        if let Some(description) = patch.description {
            if description.chars().count() > DESCRIPTION_MAX {
                return Err(DrawingError::TooLong);
            }
            next.description = description;
        }
        if let Some(shape) = patch.shape {
            if shape.kind() != next.shape.kind() {
                return Err(DrawingError::BadShape);
            }
            next.shape = tidy_shape(shape, &mut notes)?;
        }
        if let Some(style) = patch.style {
            next.style = tidy_style(style);
        }
        if let Some(on) = patch.show_description {
            next.show_description = on;
        }
        if let Some(on) = patch.show_price {
            next.show_price = on;
        }
        if let Some(on) = patch.hidden {
            next.hidden = on;
        }
        if let Some(on) = patch.locked.filter(|_| actor == Actor::Player) {
            next.locked = on;
        }
        if next != self.drawings[at] {
            next.updated_us = now_us;
            self.drawings[at] = next;
            self.changed();
        }
        Ok(Applied::Updated { notes })
    }

    fn delete(&mut self, actor: Actor, now_us: u64, id: u64) -> Result<Applied, DrawingError> {
        let at = self.position(id)?;
        if actor == Actor::Chan && self.drawings[at].locked {
            return Err(DrawingError::Locked);
        }
        let drawing = self.drawings.remove(at);
        self.forget(id);
        self.trash.push(Trashed {
            deleted_us: now_us,
            by: actor.origin(),
            drawing,
        });
        trim_trash(&mut self.trash);
        self.changed();
        Ok(Applied::Deleted)
    }

    /// Makes a copy of a drawing for the player, set a little right (and up, for a horizontal line)
    /// of the original so that it can be told apart, and returns its id. The copy has a name of its
    /// own and is neither locked nor hidden.
    pub fn duplicate(&mut self, id: u64, now_us: u64) -> Result<u64, DrawingError> {
        let source = self.get(id).ok_or(DrawingError::NotFound)?.clone();
        let reference = match &source.shape {
            Geometry::HLine { price } => *price,
            Geometry::Trend { a, .. } | Geometry::Rect { a, .. } => a.price,
            Geometry::Text { at, .. } | Geometry::Arrow { at, .. } => at.price,
            Geometry::VLine { .. } => Price::default(),
        };
        let step = price_value(reference) * COPY_STEP;
        let cmd = DrawingCommand::Create {
            symbol: source.symbol.clone(),
            shape: source.shape.translated(COPY_SLOTS, step),
            style: Some(source.style),
            show_price: Some(source.show_price),
            name: None,
            description: Some(source.description.clone()),
        };
        let Applied::Created { id: copy, .. } = self.apply(cmd, Actor::Player, now_us)? else {
            return Err(DrawingError::NotFound);
        };
        if source.show_description {
            let patch = DrawingPatch {
                show_description: Some(true),
                ..DrawingPatch::default()
            };
            self.update(Actor::Player, now_us, copy, patch, None)?;
        }
        Ok(copy)
    }

    /// Makes a drawing of hers in `group`, named after `item.name` with a number added when the
    /// name is taken, and shown on the chart with its name. The drawing is not counted against her
    /// limit per symbol; the limits per symbol and per account still hold.
    pub fn create_in_group(&mut self, group: u64, item: GroupedDrawing, now_us: u64) -> Result<Applied, DrawingError> {
        if !self.bound {
            return Err(DrawingError::NotLoggedIn);
        }
        let name = item.name.trim();
        if name.is_empty() {
            return Err(DrawingError::EmptyName);
        }
        let name = self.free_name(&item.symbol, name);
        let made = self.create(
            Actor::Chan,
            now_us,
            (item.symbol, item.shape, Some(item.style), Some(item.show_price)),
            (Some(name.clone()), Some(name)),
            Some(group),
        )?;
        if let Applied::Created { id, .. } = &made {
            if let Some(drawing) = self.drawings.iter_mut().find(|d| d.id == *id) {
                drawing.show_description = true;
            }
        }
        Ok(made)
    }

    /// `name`, or `name` and the first number from 2 up that makes it free among the drawings of
    /// `symbol`, cut so that the result is no longer than [`NAME_MAX`].
    fn free_name(&self, symbol: &str, name: &str) -> String {
        let name: String = name.chars().take(NAME_MAX).collect();
        if !self.name_taken(symbol, &name, None) {
            return name;
        }
        (2u32..)
            .map(|n| {
                let tail = format!(" {n}");
                let room = NAME_MAX - tail.chars().count();
                format!("{}{tail}", name.chars().take(room).collect::<String>())
            })
            .find(|candidate| !self.name_taken(symbol, candidate, None))
            .unwrap_or(name)
    }

    /// Takes the unlocked drawings of `group` off the store, in the order they were made, and hands
    /// them over. They do not go to the trash. A locked drawing stays where it is.
    pub fn take_group(&mut self, group: u64) -> Vec<Drawing> {
        let (taken, kept): (Vec<Drawing>, Vec<Drawing>) = std::mem::take(&mut self.drawings)
            .into_iter()
            .partition(|d| d.group == Some(group) && !d.locked);
        self.drawings = kept;
        if let Some(selected) = self.selected {
            if taken.iter().any(|d| d.id == selected) {
                self.selected = None;
            }
        }
        if !taken.is_empty() {
            self.changed();
        }
        taken
    }

    /// Puts drawings taken with [`DrawingStore::take_group`] back as they were. A name that was
    /// taken meanwhile gets a number; a drawing whose id is on the chart again, or that does not fit
    /// under the limits, is not put back and is returned.
    pub fn put_group(&mut self, drawings: Vec<Drawing>) -> Vec<Drawing> {
        let mut refused = Vec::new();
        if !self.bound {
            return drawings;
        }
        let mut put_any = false;
        for mut drawing in drawings {
            let of_symbol = self.drawings.iter().filter(|d| d.symbol == drawing.symbol).count();
            let fits = self.drawings.len() < MAX_PER_ACCOUNT && of_symbol < MAX_PER_SYMBOL;
            if !fits || self.drawings.iter().any(|d| d.id == drawing.id) {
                refused.push(drawing);
                continue;
            }
            if self.name_taken(&drawing.symbol, &drawing.name, None) {
                drawing.name = self.free_name(&drawing.symbol, &drawing.name);
            }
            self.next_id = self.next_id.max(drawing.id);
            self.drawings.push(drawing);
            put_any = true;
        }
        if put_any {
            self.changed();
        }
        refused
    }

    /// Takes a drawing out of its group, so that it stays like one the player drew.
    pub fn leave_group(&mut self, id: u64) -> Result<(), DrawingError> {
        let at = self.position(id)?;
        if self.drawings[at].group.take().is_some() {
            self.changed();
        }
        Ok(())
    }

    /// The groups that have a drawing on the store, in ascending order.
    pub fn groups(&self) -> Vec<u64> {
        let mut found: Vec<u64> = self.drawings.iter().filter_map(|d| d.group).collect();
        found.sort_unstable();
        found.dedup();
        found
    }

    /// How many drawings of `group` each symbol has, by symbol.
    pub fn group_counts(&self, group: u64) -> Vec<(String, usize)> {
        let mut counts: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
        for d in self.drawings.iter().filter(|d| d.group == Some(group)) {
            *counts.entry(d.symbol.clone()).or_default() += 1;
        }
        counts.into_iter().collect()
    }

    /// How many drawings `group` has.
    pub fn group_len(&self, group: u64) -> usize {
        self.drawings.iter().filter(|d| d.group == Some(group)).count()
    }

    /// How many drawings belong to a group, whatever the group.
    pub fn grouped_len(&self) -> usize {
        self.drawings.iter().filter(|d| d.group.is_some()).count()
    }

    /// Whether a deleted drawing of `symbol` can be brought back.
    pub fn can_undo(&self, symbol: &str) -> bool {
        self.trash.iter().any(|t| t.drawing.symbol == symbol)
    }

    fn undo_delete(&mut self, symbol: &str) -> Result<Applied, DrawingError> {
        let last = self.trash.iter().rposition(|t| t.drawing.symbol == symbol);
        let Trashed { mut drawing, .. } = self.trash.remove(last.ok_or(DrawingError::NothingToUndo)?);
        if self.name_taken(&drawing.symbol, &drawing.name, None) {
            drawing.name = format!("{}{}", drawing.name, ZH.drawing_restored_suffix);
        }
        let id = drawing.id;
        self.drawings.push(drawing);
        self.changed();
        Ok(Applied::Restored { id })
    }
}

/// The id of a drawing as the chart knows it.
pub fn object_id(id: u64) -> ObjectId {
    id
}

#[cfg(test)]
mod tests {
    use kunlun_trading_app::model::chart_objects::{LineStyle, TextAlign};

    use super::*;

    const NOW: u64 = 1_000_000;

    fn price(cents: i64) -> Price {
        Price::new(cents, 2).expect("a price")
    }

    fn anchor(time_us: i64, cents: i64) -> Anchor {
        Anchor {
            time_us,
            price: price(cents),
        }
    }

    fn hline(cents: i64) -> Geometry {
        Geometry::HLine { price: price(cents) }
    }

    fn rect() -> Geometry {
        Geometry::Rect {
            a: anchor(100, 1_000),
            b: anchor(200, 2_000),
        }
    }

    fn text(words: &str) -> Geometry {
        Geometry::Text {
            at: anchor(100, 1_000),
            text: words.into(),
            size: 13,
            align: TextAlign::default(),
            boxed: false,
        }
    }

    fn create(symbol: &str, shape: Geometry) -> DrawingCommand {
        DrawingCommand::Create {
            symbol: symbol.into(),
            shape,
            style: None,
            show_price: None,
            name: None,
            description: None,
        }
    }

    fn named(symbol: &str, shape: Geometry, name: &str) -> DrawingCommand {
        DrawingCommand::Create {
            symbol: symbol.into(),
            shape,
            style: None,
            show_price: None,
            name: Some(name.into()),
            description: None,
        }
    }

    fn styled(symbol: &str, shape: Geometry, style: ObjectStyle) -> DrawingCommand {
        DrawingCommand::Create {
            symbol: symbol.into(),
            shape,
            style: Some(style),
            show_price: None,
            name: None,
            description: None,
        }
    }

    fn undo(symbol: &str) -> DrawingCommand {
        DrawingCommand::UndoDelete { symbol: symbol.into() }
    }

    fn open() -> DrawingStore {
        let mut store = DrawingStore::default();
        store.reset(true);
        store
    }

    fn made(store: &mut DrawingStore, symbol: &str, shape: Geometry, actor: Actor) -> u64 {
        match store.apply(create(symbol, shape), actor, NOW) {
            Ok(Applied::Created { id, .. }) => id,
            other => panic!("{other:?}"),
        }
    }

    fn names(store: &DrawingStore) -> Vec<String> {
        store.drawings().iter().map(|d| d.name.clone()).collect()
    }

    #[test]
    fn nothing_is_made_before_an_account_is_open_and_closing_forgets_everything() {
        let mut store = DrawingStore::default();
        assert_eq!(
            store.apply(create("600519", hline(1_000)), Actor::Player, NOW),
            Err(DrawingError::NotLoggedIn)
        );
        store.reset(true);
        let id = made(&mut store, "600519", hline(1_000), Actor::Player);
        store.select(Some(id));
        store.set_tool(Some(DrawTool::Rect));
        let revision = store.revision();
        store.reset(false);
        assert!(store.drawings().is_empty() && store.trash().is_empty() && !store.is_bound());
        assert_eq!((store.selected(), store.tool()), (None, None));
        assert!(store.revision() > revision, "the chart is given the empty list");
        assert_eq!(
            store.apply(undo("600519"), Actor::Player, NOW),
            Err(DrawingError::NotLoggedIn)
        );
    }

    #[test]
    fn a_new_drawing_gets_the_next_id_a_name_of_its_kind_and_the_look_of_its_tool() {
        let mut store = open();
        let first = store.apply(create("600519", hline(1_500_000)), Actor::Player, NOW);
        assert_eq!(
            first,
            Ok(Applied::Created {
                id: 1,
                name: format!("{} 1", ZH.draw_tool_hline),
                notes: Vec::new()
            })
        );
        made(&mut store, "600519", hline(1_400_000), Actor::Player);
        made(&mut store, "600519", rect(), Actor::Chan);
        made(&mut store, "000001", hline(1_000), Actor::Player);
        let hl = ZH.draw_tool_hline;
        assert_eq!(
            names(&store),
            [
                format!("{hl} 1"),
                format!("{hl} 2"),
                format!("{} 1", ZH.draw_tool_rect),
                format!("{hl} 3"),
            ],
            "the numbers run over the account, a name is unique within its symbol"
        );
        let drawn = store.get(3).unwrap();
        assert_eq!(drawn.origin, Origin::Chan);
        assert_eq!(drawn.style, default_style(DrawTool::Rect));
        assert_eq!((drawn.created_us, drawn.updated_us), (NOW, NOW));
        assert!(!drawn.locked && !drawn.hidden);
        assert_eq!(store.get(1).unwrap().origin, Origin::Player);
    }

    #[test]
    fn a_given_name_must_be_free_not_empty_and_not_too_long() {
        let mut store = open();
        let named = |name: &str| named("600519", hline(1_000), name);
        assert!(matches!(
            store.apply(named("压力"), Actor::Player, NOW),
            Ok(Applied::Created { .. })
        ));
        assert_eq!(
            store.apply(named("压力"), Actor::Player, NOW),
            Err(DrawingError::NameTaken)
        );
        assert_eq!(
            store.apply(named("  "), Actor::Player, NOW),
            Err(DrawingError::EmptyName)
        );
        assert_eq!(
            store.apply(named(&"长".repeat(NAME_MAX + 1)), Actor::Player, NOW),
            Err(DrawingError::TooLong)
        );
        // Another symbol may use the name.
        assert!(store
            .apply(super::tests::named("000001", hline(1_000), "压力"), Actor::Player, NOW)
            .is_ok());
        // A generated name steps over one that a hand took.
        made(&mut store, "600519", hline(1_100), Actor::Player);
        let taken = DrawingCommand::Update {
            id: 3,
            patch: DrawingPatch {
                name: Some(format!("{} 2", ZH.draw_tool_hline)),
                ..DrawingPatch::default()
            },
            base_updated_us: None,
        };
        assert!(store.apply(taken, Actor::Player, NOW).is_ok());
        let next = made(&mut store, "600519", hline(1_200), Actor::Player);
        assert_eq!(store.get(next).unwrap().name, format!("{} 3", ZH.draw_tool_hline));
    }

    #[test]
    fn symbols_prices_texts_and_widths_are_checked_and_tidied() {
        let mut store = open();
        for bad in ["60051", "6005190", "60051a", ""] {
            assert_eq!(
                store.apply(create(bad, hline(1_000)), Actor::Player, NOW),
                Err(DrawingError::BadSymbol),
                "{bad:?}"
            );
        }
        for cents in [0, -5] {
            assert_eq!(
                store.apply(
                    create(
                        "600519",
                        Geometry::HLine {
                            price: Price {
                                mantissa: cents,
                                scale: 2
                            }
                        }
                    ),
                    Actor::Player,
                    NOW
                ),
                Err(DrawingError::BadPrice)
            );
        }
        // A price of another scale becomes two decimals; a rounded one says so.
        let whole = Price { mantissa: 15, scale: 0 };
        let Ok(Applied::Created { id, notes, .. }) =
            store.apply(create("600519", Geometry::HLine { price: whole }), Actor::Player, NOW)
        else {
            panic!("created")
        };
        assert!(notes.is_empty());
        assert_eq!(store.get(id).unwrap().shape, hline(1_500));
        let fine = Price {
            mantissa: 15_123,
            scale: 3,
        };
        let Ok(Applied::Created { id, notes, .. }) =
            store.apply(create("600519", Geometry::HLine { price: fine }), Actor::Player, NOW)
        else {
            panic!("created")
        };
        assert_eq!(notes, [ZH.drawing_note_rounded]);
        assert_eq!(store.get(id).unwrap().shape, hline(1_512));
        // Text: too long is refused, the size is kept between 10 and 32.
        assert_eq!(
            store.apply(create("600519", text(&"字".repeat(TEXT_MAX + 1))), Actor::Player, NOW),
            Err(DrawingError::TooLong)
        );
        let big = Geometry::Text {
            at: anchor(100, 1_000),
            text: "x".into(),
            size: 99,
            align: TextAlign::default(),
            boxed: false,
        };
        let id = made(&mut store, "600519", big, Actor::Player);
        assert!(matches!(store.get(id).unwrap().shape, Geometry::Text { size: 32, .. }));
        let thin = ObjectStyle {
            width: 0,
            ..default_style(DrawTool::Rect)
        };
        let Ok(Applied::Created { id, .. }) = store.apply(styled("600519", rect(), thin), Actor::Player, NOW) else {
            panic!("created")
        };
        assert_eq!(store.get(id).unwrap().style.width, 1);
    }

    #[test]
    fn the_limits_hold_per_symbol_per_account_and_for_what_she_made() {
        let mut store = open();
        for n in 0..MAX_CHAN_PER_SYMBOL {
            made(&mut store, "600519", hline(1_000 + n as i64), Actor::Chan);
        }
        assert_eq!(
            store.apply(create("600519", hline(5_000)), Actor::Chan, NOW),
            Err(DrawingError::ChanLimitReached)
        );
        assert!(store.apply(create("600519", hline(5_000)), Actor::Player, NOW).is_ok());
        assert!(store.apply(create("000001", hline(500)), Actor::Chan, NOW).is_ok());
        for n in 0..MAX_PER_SYMBOL - MAX_CHAN_PER_SYMBOL - 1 {
            made(&mut store, "600519", hline(6_000 + n as i64), Actor::Player);
        }
        assert_eq!(
            store.drawings().iter().filter(|d| d.symbol == "600519").count(),
            MAX_PER_SYMBOL
        );
        assert_eq!(
            store.apply(create("600519", hline(9_000)), Actor::Player, NOW),
            Err(DrawingError::LimitReached)
        );
        // The account: other symbols until 2,000.
        let mut number = 100_000u32;
        while store.drawings().len() < MAX_PER_ACCOUNT {
            number += 1;
            let symbol = number.to_string();
            for _ in 0..MAX_PER_SYMBOL.min(MAX_PER_ACCOUNT - store.drawings().len()) {
                made(&mut store, &symbol, hline(1_000), Actor::Player);
            }
        }
        assert_eq!(
            store.apply(create("300750", hline(1_000)), Actor::Player, NOW),
            Err(DrawingError::AccountLimitReached)
        );
    }

    #[test]
    fn an_update_changes_what_the_patch_names_and_stamps_the_time_only_when_something_changed() {
        let mut store = open();
        let id = made(&mut store, "600519", hline(1_500), Actor::Player);
        let revision = store.revision();
        let patch = |patch| DrawingCommand::Update {
            id,
            patch,
            base_updated_us: None,
        };
        let same = store.apply(
            patch(DrawingPatch {
                shape: Some(hline(1_500)),
                ..DrawingPatch::default()
            }),
            Actor::Player,
            NOW + 5,
        );
        assert_eq!(same, Ok(Applied::Updated { notes: Vec::new() }));
        assert_eq!((store.revision(), store.get(id).unwrap().updated_us), (revision, NOW));
        let moved = store.apply(
            patch(DrawingPatch {
                shape: Some(hline(1_600)),
                description: Some("前高".into()),
                show_description: Some(true),
                hidden: Some(false),
                ..DrawingPatch::default()
            }),
            Actor::Player,
            NOW + 9,
        );
        assert!(moved.is_ok());
        let d = store.get(id).unwrap();
        assert_eq!(
            (d.shape.clone(), d.description.as_str(), d.updated_us),
            (hline(1_600), "前高", NOW + 9)
        );
        assert_eq!(store.revision(), revision + 1);
        assert_eq!(
            store.apply(
                patch(DrawingPatch {
                    shape: Some(rect()),
                    ..DrawingPatch::default()
                }),
                Actor::Player,
                NOW
            ),
            Err(DrawingError::BadShape),
            "a line stays a line"
        );
        assert_eq!(
            store.apply(
                DrawingCommand::Update {
                    id: 99,
                    patch: DrawingPatch::default(),
                    base_updated_us: None
                },
                Actor::Player,
                NOW
            ),
            Err(DrawingError::NotFound)
        );
        // A sender that saw an older state is refused.
        let stale = DrawingCommand::Update {
            id,
            patch: DrawingPatch {
                hidden: Some(true),
                ..DrawingPatch::default()
            },
            base_updated_us: Some(NOW),
        };
        assert_eq!(store.apply(stale, Actor::Player, NOW + 20), Err(DrawingError::Stale));
        let fresh = DrawingCommand::Update {
            id,
            patch: DrawingPatch {
                hidden: Some(true),
                ..DrawingPatch::default()
            },
            base_updated_us: Some(NOW + 9),
        };
        assert!(store.apply(fresh, Actor::Player, NOW + 20).is_ok());
        assert!(store.get(id).unwrap().hidden);
    }

    #[test]
    fn a_locked_drawing_is_closed_to_her_and_to_the_players_edits_but_not_to_its_toggles() {
        let mut store = open();
        let id = made(&mut store, "600519", hline(1_500), Actor::Player);
        let lock = |on| DrawingCommand::Update {
            id,
            patch: DrawingPatch {
                locked: Some(on),
                ..DrawingPatch::default()
            },
            base_updated_us: None,
        };
        // She cannot lock: the request changes nothing.
        assert!(store.apply(lock(true), Actor::Chan, NOW).is_ok());
        assert!(!store.get(id).unwrap().locked);
        assert!(store.apply(lock(true), Actor::Player, NOW).is_ok());
        assert!(store.get(id).unwrap().locked);
        let rename = DrawingCommand::Update {
            id,
            patch: DrawingPatch {
                name: Some("x".into()),
                ..DrawingPatch::default()
            },
            base_updated_us: None,
        };
        assert_eq!(store.apply(rename.clone(), Actor::Chan, NOW), Err(DrawingError::Locked));
        assert_eq!(
            store.apply(DrawingCommand::Delete { id }, Actor::Chan, NOW),
            Err(DrawingError::Locked)
        );
        // The player's own edit is refused as well, and so is one that rides on the unlocking.
        assert_eq!(
            store.apply(rename.clone(), Actor::Player, NOW),
            Err(DrawingError::Locked)
        );
        let unlock_and_rename = DrawingCommand::Update {
            id,
            patch: DrawingPatch {
                name: Some("x".into()),
                locked: Some(false),
                ..DrawingPatch::default()
            },
            base_updated_us: None,
        };
        assert_eq!(
            store.apply(unlock_and_rename, Actor::Player, NOW),
            Err(DrawingError::Locked)
        );
        // Hiding and unlocking do not change the drawing, so a lock lets them through.
        let hide = DrawingCommand::Update {
            id,
            patch: DrawingPatch {
                hidden: Some(true),
                ..DrawingPatch::default()
            },
            base_updated_us: None,
        };
        assert!(store.apply(hide, Actor::Player, NOW).is_ok());
        assert!(store.apply(lock(false), Actor::Player, NOW).is_ok());
        assert!(store.apply(rename, Actor::Player, NOW).is_ok());
        assert!(store.apply(DrawingCommand::Delete { id }, Actor::Chan, NOW).is_ok());
        assert_eq!(store.trash()[0].by, Origin::Chan);
    }

    #[test]
    fn a_deleted_drawing_goes_to_the_trash_and_comes_back_newest_first() {
        let mut store = open();
        let a = made(&mut store, "600519", hline(1_000), Actor::Player);
        let b = made(&mut store, "600519", hline(2_000), Actor::Player);
        store.select(Some(a));
        assert_eq!(
            store.apply(DrawingCommand::Delete { id: a }, Actor::Player, NOW + 1),
            Ok(Applied::Deleted)
        );
        assert_eq!(store.selected(), None, "a deleted drawing is not selected");
        assert!(store.get(a).is_none());
        assert_eq!(store.trash().len(), 1);
        assert_eq!(
            store.apply(DrawingCommand::Delete { id: b }, Actor::Player, NOW + 2),
            Ok(Applied::Deleted)
        );
        assert_eq!(
            store.apply(undo("600519"), Actor::Player, NOW),
            Ok(Applied::Restored { id: b })
        );
        assert_eq!(
            store.apply(undo("600519"), Actor::Player, NOW),
            Ok(Applied::Restored { id: a })
        );
        assert_eq!(
            store.apply(undo("600519"), Actor::Player, NOW),
            Err(DrawingError::NothingToUndo)
        );
        assert_eq!(store.get(a).unwrap().shape, hline(1_000), "as it was");
        // A name taken meanwhile gets a mark.
        store
            .apply(DrawingCommand::Delete { id: a }, Actor::Player, NOW)
            .unwrap();
        let name = format!("{} 1", ZH.draw_tool_hline);
        let again = named("600519", hline(3_000), &name);
        store.apply(again, Actor::Player, NOW).unwrap();
        store.apply(undo("600519"), Actor::Player, NOW).unwrap();
        assert_eq!(
            store.get(a).unwrap().name,
            format!("{name}{}", ZH.drawing_restored_suffix)
        );
    }

    #[test]
    fn each_symbol_brings_back_its_own_last_one_and_keeps_its_own_twenty() {
        let mut store = open();
        let delete = |store: &mut DrawingStore, id| {
            store.apply(DrawingCommand::Delete { id }, Actor::Player, NOW).unwrap();
        };
        let first = made(&mut store, "600519", hline(1_000), Actor::Player);
        let second = made(&mut store, "600519", hline(2_000), Actor::Player);
        delete(&mut store, first);
        delete(&mut store, second);
        assert!(store.can_undo("600519") && !store.can_undo("000001"));
        assert_eq!(
            store.apply(undo("000001"), Actor::Player, NOW),
            Err(DrawingError::NothingToUndo)
        );
        // Many deleted later on another symbol push none of this one out.
        for n in 0..TRASH_MAX as i64 + 3 {
            let id = made(&mut store, "000001", hline(100 + n), Actor::Player);
            delete(&mut store, id);
        }
        assert_eq!(store.trash().len(), TRASH_MAX + 2);
        for id in [second, first] {
            assert_eq!(
                store.apply(undo("600519"), Actor::Player, NOW),
                Ok(Applied::Restored { id })
            );
        }
        assert!(!store.can_undo("600519") && store.can_undo("000001"));
        assert!(store.drawings().iter().all(|d| d.symbol == "600519"));
    }

    #[test]
    fn the_trash_keeps_the_last_twenty() {
        let mut store = open();
        let ids: Vec<u64> = (0..TRASH_MAX as i64 + 5)
            .map(|n| made(&mut store, "600519", hline(1_000 + n), Actor::Player))
            .collect();
        for id in &ids {
            store
                .apply(DrawingCommand::Delete { id: *id }, Actor::Player, NOW)
                .unwrap();
        }
        assert_eq!(store.trash().len(), TRASH_MAX);
        assert_eq!(store.trash()[0].drawing.id, ids[5], "the oldest five went");
    }

    #[test]
    fn a_discarded_drawing_is_gone_for_good() {
        let mut store = open();
        let id = made(&mut store, "600519", text("文字"), Actor::Player);
        store.select(Some(id));
        assert_eq!(
            store.apply(DrawingCommand::Discard { id }, Actor::Player, NOW),
            Ok(Applied::Discarded)
        );
        assert!(store.drawings().is_empty() && store.trash().is_empty());
        assert_eq!(store.selected(), None);
        assert_eq!(
            store.apply(DrawingCommand::Discard { id }, Actor::Player, NOW),
            Err(DrawingError::NotFound)
        );
    }

    #[test]
    fn a_list_comes_newest_first_and_can_be_narrowed() {
        let mut store = open();
        made(&mut store, "600519", hline(1_000), Actor::Player);
        made(&mut store, "600519", rect(), Actor::Chan);
        made(&mut store, "000001", hline(500), Actor::Chan);
        let list = |symbol: Option<&str>, origin, kind| match store.clone().apply(
            DrawingCommand::List {
                symbol: symbol.map(str::to_string),
                origin,
                kind,
            },
            Actor::Chan,
            NOW,
        ) {
            Ok(Applied::Listed(found)) => found.iter().map(|d| d.id).collect::<Vec<_>>(),
            other => panic!("{other:?}"),
        };
        assert_eq!(list(None, None, None), [3, 2, 1]);
        assert_eq!(list(Some("600519"), None, None), [2, 1]);
        assert_eq!(list(None, Some(Origin::Chan), None), [3, 2]);
        assert_eq!(list(None, None, Some(ObjectKind::HLine)), [3, 1]);
        assert_eq!(
            store
                .apply(DrawingCommand::Get { id: 2 }, Actor::Chan, NOW)
                .map(|a| matches!(a, Applied::Got(d) if d.id == 2)),
            Ok(true)
        );
        assert_eq!(
            store.apply(DrawingCommand::Get { id: 7 }, Actor::Chan, NOW),
            Err(DrawingError::NotFound)
        );
    }

    #[test]
    fn the_chart_is_given_the_drawings_that_are_not_hidden_with_their_label_and_lock() {
        let mut store = open();
        let first = made(&mut store, "600519", hline(1_500), Actor::Player);
        let second = made(&mut store, "600519", rect(), Actor::Player);
        let third = made(&mut store, "600519", text("memo"), Actor::Player);
        let patch = |id, patch| {
            store
                .clone()
                .apply(
                    DrawingCommand::Update {
                        id,
                        patch,
                        base_updated_us: None,
                    },
                    Actor::Player,
                    NOW,
                )
                .map(|_| ())
        };
        let _ = patch(first, DrawingPatch::default());
        for (id, p) in [
            (
                first,
                DrawingPatch {
                    description: Some("前高".into()),
                    show_description: Some(true),
                    ..DrawingPatch::default()
                },
            ),
            (
                second,
                DrawingPatch {
                    locked: Some(true),
                    ..DrawingPatch::default()
                },
            ),
            (
                third,
                DrawingPatch {
                    hidden: Some(true),
                    ..DrawingPatch::default()
                },
            ),
        ] {
            store
                .apply(
                    DrawingCommand::Update {
                        id,
                        patch: p,
                        base_updated_us: None,
                    },
                    Actor::Player,
                    NOW,
                )
                .unwrap();
        }
        let objects = store.chart_objects();
        assert_eq!(objects.iter().map(|o| o.id).collect::<Vec<_>>(), [first, second]);
        assert_eq!(objects[0].label.as_deref(), Some("前高"));
        assert!(objects[0].selectable && !objects[1].selectable);
        assert_eq!(objects[1].label, None);
        assert_eq!(object_id(first), first);
        assert_eq!(objects[0].style.line, LineStyle::Solid);
    }

    #[test]
    fn a_stressed_drawing_is_one_step_wider_on_the_chart_and_the_store_does_not_know() {
        let mut store = open();
        let first = made(&mut store, "600519", hline(1_500), Actor::Player);
        let second = made(&mut store, "600519", hline(1_600), Actor::Player);
        let revision = store.revision();
        let plain = store.chart_objects();
        assert_eq!(store.chart_objects_stressed(&[]), plain);
        let stressed = store.chart_objects_stressed(&[second, 999]);
        assert_eq!(stressed[0], plain[0]);
        assert_eq!(stressed[1].style.width, plain[1].style.width + 1);
        assert_eq!(
            ChartObject {
                style: ObjectStyle {
                    width: plain[1].style.width,
                    ..stressed[1].style
                },
                ..stressed[1].clone()
            },
            plain[1],
            "nothing but the width differs"
        );
        // The widest stays the widest.
        let widest = ObjectStyle {
            width: MAX_WIDTH,
            ..store.get(first).unwrap().style
        };
        store
            .apply(
                DrawingCommand::Update {
                    id: first,
                    patch: DrawingPatch {
                        style: Some(widest),
                        ..DrawingPatch::default()
                    },
                    base_updated_us: None,
                },
                Actor::Player,
                NOW,
            )
            .unwrap();
        assert_eq!(store.chart_objects_stressed(&[first])[0].style.width, MAX_WIDTH);
        assert_eq!(
            store.get(second).unwrap().style.width,
            plain[1].style.width,
            "the store is as it was"
        );
        assert_eq!(store.revision(), revision + 1, "only the update counted");
    }

    #[test]
    fn the_revision_counts_changes_of_the_drawings_and_not_of_the_selection_or_the_tool() {
        let mut store = open();
        let revision = store.revision();
        let id = made(&mut store, "600519", hline(1_500), Actor::Player);
        assert_eq!(store.revision(), revision + 1);
        store.select(Some(id));
        store.select(Some(99));
        assert_eq!(store.selected(), None, "there is no drawing 99");
        store.set_tool(Some(DrawTool::Trend));
        assert_eq!(store.revision(), revision + 1);
        store.apply(DrawingCommand::Delete { id }, Actor::Player, NOW).unwrap();
        store.apply(undo("600519"), Actor::Player, NOW).unwrap();
        assert_eq!(store.revision(), revision + 3);
        store.apply(DrawingCommand::Get { id }, Actor::Player, NOW).unwrap();
        assert_eq!(store.revision(), revision + 3, "a question changes nothing");
    }

    #[test]
    fn what_the_pointer_makes_on_the_chart_becomes_drawings_selections_and_requests() {
        let mut store = open();
        store.set_tool(Some(DrawTool::FilledRect));
        let created = ObjectEvent::Created {
            tool: DrawTool::FilledRect,
            symbol: "600519".into(),
            geometry: rect(),
        };
        store.on_event(created, NOW).unwrap();
        store.on_event(ObjectEvent::ToolDone, NOW).unwrap();
        assert_eq!(store.tool(), None);
        let d = store.get(1).unwrap();
        assert_eq!(d.origin, Origin::Player);
        assert!(
            d.style.fill && d.style.background,
            "the look of the filled rectangle tool"
        );
        assert_eq!(store.selected(), Some(1), "a new drawing is selected");
        // Moved: only the points change.
        store
            .on_event(
                ObjectEvent::Changed {
                    id: 1,
                    geometry: Geometry::Rect {
                        a: anchor(300, 1_000),
                        b: anchor(400, 2_000),
                    },
                },
                NOW + 3,
            )
            .unwrap();
        assert_eq!(store.get(1).unwrap().updated_us, NOW + 3);
        assert_eq!(store.get(1).unwrap().style, default_style(DrawTool::FilledRect));
        // A new text has words.
        store
            .on_event(
                ObjectEvent::Created {
                    tool: DrawTool::Text,
                    symbol: "600519".into(),
                    geometry: text(""),
                },
                NOW,
            )
            .unwrap();
        assert!(matches!(&store.get(2).unwrap().shape, Geometry::Text { text, .. } if text == ZH.draw_tool_text));
        // Selecting and the panels' requests.
        assert_eq!(
            store.take_requests(),
            [Request::NewText(2)],
            "a new text asks for its words"
        );
        store.on_event(ObjectEvent::Selected(None), NOW).unwrap();
        assert_eq!(store.selected(), None);
        store.on_event(ObjectEvent::Selected(Some(1)), NOW).unwrap();
        assert_eq!(store.selected(), Some(1));
        store.on_event(ObjectEvent::OpenProperties { id: 2 }, NOW).unwrap();
        store
            .on_event(ObjectEvent::ContextMenu { id: 1, at: (3.0, 4.0) }, NOW)
            .unwrap();
        assert_eq!(
            store.take_requests(),
            [Request::Properties(2), Request::Menu { id: 1, at: (3.0, 4.0) }]
        );
        assert!(store.take_requests().is_empty());
        // A refused command says why and changes nothing.
        let too_many = ObjectEvent::Created {
            tool: DrawTool::HLine,
            symbol: "12".into(),
            geometry: hline(1_000),
        };
        assert_eq!(store.on_event(too_many, NOW), Err(DrawingError::BadSymbol));
        assert_eq!(store.drawings().len(), 2);
    }

    #[test]
    fn the_pen_colours_what_the_player_draws_next_and_neither_what_is_there_nor_what_she_draws() {
        let mut store = open();
        let draw = |store: &mut DrawingStore, tool: DrawTool, geometry: Geometry| {
            store
                .on_event(
                    ObjectEvent::Created {
                        tool,
                        symbol: "600519".into(),
                        geometry,
                    },
                    NOW,
                )
                .unwrap();
            store.drawings().last().unwrap().style
        };
        let before = draw(&mut store, DrawTool::HLine, hline(1_000));
        assert_eq!(before, default_style(DrawTool::HLine), "no pen: the colour of the tool");
        let revision = store.revision();
        store.mark_saved();
        store.set_pen(Some([10, 200, 30]));
        assert!(store.is_dirty(), "the pen is kept");
        assert_eq!(store.revision(), revision, "the chart's list is the same");
        assert_eq!(store.get(1).unwrap().style, before, "what is there keeps its colour");
        for tool in [DrawTool::Rect, DrawTool::FilledRect, DrawTool::Trend] {
            let Geometry::Rect { a, b } = rect() else { panic!() };
            let style = draw(&mut store, tool, Geometry::of_tool(tool, a, b));
            assert_eq!(style.rgba, [10, 200, 30, 255], "{tool:?}");
            assert_eq!(style.fill, tool == DrawTool::FilledRect, "{tool:?}");
        }
        let arrow = Geometry::Arrow {
            at: anchor(100, 1_000),
            dir: ArrowDir::Down,
        };
        let tool = DrawTool::Arrow(ArrowDir::Down);
        assert_eq!(draw(&mut store, tool, arrow.clone()).rgba, [10, 200, 30, 255]);
        // Hers, made without a look, has the one of the tool; a copy has that of its original.
        let hers = made(&mut store, "600519", arrow, Actor::Chan);
        assert_eq!(store.get(hers).unwrap().style, default_style(tool));
        let copy = store.duplicate(1, NOW).unwrap();
        assert_eq!(store.get(copy).unwrap().style, before);
        store.mark_saved();
        store.set_pen(Some([10, 200, 30]));
        assert!(!store.is_dirty(), "the same colour again changes nothing");
        store.set_pen(None);
        assert_eq!(draw(&mut store, DrawTool::HLine, hline(1_000)), before);
        // Another account starts with none.
        store.set_pen(Some([1, 1, 1]));
        store.reset(true);
        assert_eq!(store.pen(), None);
    }

    #[test]
    fn an_arrow_is_a_drawing_like_the_others_with_a_name_and_a_number_of_its_own() {
        let mut store = open();
        let arrow = |dir| Geometry::Arrow {
            at: anchor(100, 1_000),
            dir,
        };
        let id = made(&mut store, "600519", arrow(ArrowDir::Left), Actor::Player);
        made(&mut store, "600519", hline(1_000), Actor::Player);
        made(&mut store, "600519", arrow(ArrowDir::Up), Actor::Player);
        let word = ZH.draw_tool_arrow;
        assert_eq!(
            names(&store),
            [
                format!("{word} 1"),
                format!("{} 1", ZH.draw_tool_hline),
                format!("{word} 2")
            ]
        );
        assert_eq!(
            store.get(id).unwrap().style,
            default_style(DrawTool::Arrow(ArrowDir::Left))
        );
        // It can be turned, and it cannot become another kind.
        let update = |shape| DrawingCommand::Update {
            id,
            patch: DrawingPatch {
                shape: Some(shape),
                ..DrawingPatch::default()
            },
            base_updated_us: None,
        };
        store.apply(update(arrow(ArrowDir::Right)), Actor::Player, NOW).unwrap();
        assert_eq!(store.get(id).unwrap().shape, arrow(ArrowDir::Right));
        assert_eq!(
            store.apply(update(hline(1_000)), Actor::Player, NOW),
            Err(DrawingError::BadShape)
        );
        let copy = store.duplicate(id, NOW).unwrap();
        assert!(matches!(
            store.get(copy).unwrap().shape,
            Geometry::Arrow { dir: ArrowDir::Right, at } if at != anchor(100, 1_000)
        ));
    }

    #[test]
    fn the_store_is_changed_from_its_first_change_until_it_is_written_and_a_read_one_is_not() {
        let mut store = open();
        assert!(!store.is_dirty());
        let id = made(&mut store, "600519", hline(1_500), Actor::Player);
        assert!(store.is_dirty());
        store.mark_saved();
        store.select(Some(id));
        store.set_tool(Some(DrawTool::Rect));
        assert!(!store.is_dirty(), "the selection and the tool are not kept");
        store.apply(DrawingCommand::Delete { id }, Actor::Player, NOW).unwrap();
        assert!(store.is_dirty(), "a deletion moves a drawing into the trash");
        store.mark_saved();
        store.apply(undo("600519"), Actor::Player, NOW).unwrap();
        assert!(store.is_dirty());
        let text = store.to_json();
        let mut other = open();
        let revision = other.revision();
        other.restore(DrawingStore::from_json(&text).unwrap());
        assert!(!other.is_dirty() && other.is_bound());
        assert!(other.revision() > revision, "the chart is given what the file held");
        assert_eq!(other.drawings(), store.drawings());
    }

    #[test]
    fn a_copy_is_set_beside_the_original_with_a_name_of_its_own_and_is_neither_locked_nor_hidden() {
        let mut store = open();
        let id = made(&mut store, "600519", rect(), Actor::Chan);
        let patch = DrawingPatch {
            description: Some("前高".into()),
            show_description: Some(true),
            locked: Some(true),
            ..DrawingPatch::default()
        };
        let update = DrawingCommand::Update {
            id,
            patch,
            base_updated_us: None,
        };
        store.apply(update, Actor::Player, NOW).unwrap();
        let copy = store.duplicate(id, NOW + 1).unwrap();
        let (a, b) = (store.get(id).unwrap(), store.get(copy).unwrap());
        assert_ne!(copy, id);
        assert_ne!(a.name, b.name);
        assert_eq!(
            (b.origin, b.description.as_str(), b.show_description),
            (Origin::Player, "前高", true)
        );
        assert!(!b.locked && !b.hidden && a.locked);
        assert_ne!(a.shape, b.shape);
        assert_eq!(a.style, b.style);
        let shifted = Geometry::Rect {
            a: anchor(100, 1_000),
            b: anchor(200, 2_000),
        }
        .translated(COPY_SLOTS, price_value(price(1_000)) * COPY_STEP);
        assert_eq!(b.shape, shifted);
        assert_eq!(store.duplicate(99, NOW), Err(DrawingError::NotFound));
        // A horizontal line moves up only.
        let line = made(&mut store, "600519", hline(100_000), Actor::Player);
        let line_copy = store.duplicate(line, NOW).unwrap();
        assert_eq!(store.get(line_copy).unwrap().shape, hline(100_200));
    }

    fn grouped(symbol: &str, cents: i64, name: &str) -> GroupedDrawing {
        GroupedDrawing {
            symbol: symbol.into(),
            shape: hline(cents),
            style: default_style(DrawTool::HLine),
            show_price: true,
            name: name.into(),
        }
    }

    fn in_group(store: &mut DrawingStore, group: u64, item: GroupedDrawing) -> u64 {
        match store.create_in_group(group, item, NOW) {
            Ok(Applied::Created { id, .. }) => id,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_drawing_made_for_a_group_is_hers_shows_its_name_and_takes_a_number_when_the_name_is_taken() {
        let mut store = open();
        let first = in_group(&mut store, 77, grouped("600519", 1_000, "今日控制点"));
        let second = in_group(&mut store, 77, grouped("600519", 1_100, "今日控制点"));
        let third = in_group(&mut store, 77, grouped("600519", 1_200, "今日控制点"));
        let other = in_group(&mut store, 77, grouped("000001", 1_300, "今日控制点"));
        assert_eq!(store.get(first).unwrap().name, "今日控制点");
        assert_eq!(store.get(second).unwrap().name, "今日控制点 2");
        assert_eq!(store.get(third).unwrap().name, "今日控制点 3");
        assert_eq!(
            store.get(other).unwrap().name,
            "今日控制点",
            "numbers run within a symbol"
        );
        let d = store.get(first).unwrap();
        assert_eq!((d.origin, d.group), (Origin::Chan, Some(77)));
        assert!(
            d.show_description && d.description == "今日控制点",
            "the name is drawn on the chart"
        );
        assert!(store.chart_objects().iter().all(|o| o.label.is_some()));
        // A name at the longest has room for its number.
        let long = "长".repeat(NAME_MAX);
        in_group(&mut store, 77, grouped("600519", 1_400, &long));
        let id = in_group(&mut store, 77, grouped("600519", 1_500, &long));
        assert_eq!(store.get(id).unwrap().name.chars().count(), NAME_MAX);
        assert!(store.get(id).unwrap().name.ends_with(" 2"));
        assert_eq!(
            store.create_in_group(77, grouped("600519", 1_000, "  "), NOW),
            Err(DrawingError::EmptyName)
        );
        assert_eq!(
            store.create_in_group(77, grouped("12345", 1_000, "x"), NOW),
            Err(DrawingError::BadSymbol)
        );
        assert_eq!(
            DrawingStore::default().create_in_group(1, grouped("600519", 1_000, "x"), NOW),
            Err(DrawingError::NotLoggedIn)
        );
    }

    #[test]
    fn a_group_is_not_counted_against_her_limit_per_symbol_and_its_own_limits_still_hold() {
        let mut store = open();
        for n in 0..MAX_CHAN_PER_SYMBOL {
            made(&mut store, "600519", hline(1_000 + n as i64), Actor::Chan);
        }
        assert_eq!(
            store.apply(create("600519", hline(5_000)), Actor::Chan, NOW),
            Err(DrawingError::ChanLimitReached)
        );
        in_group(&mut store, 5, grouped("600519", 6_000, "组内"));
        in_group(&mut store, 5, grouped("600519", 6_100, "组内二"));
        assert_eq!(
            store.apply(create("600519", hline(5_000)), Actor::Chan, NOW),
            Err(DrawingError::ChanLimitReached),
            "the group's drawings do not make room, and do not use hers up"
        );
        let mut cents = 7_000;
        while store.drawings().iter().filter(|d| d.symbol == "600519").count() < MAX_PER_SYMBOL {
            cents += 1;
            in_group(&mut store, 5, grouped("600519", cents, &format!("线{cents}")));
        }
        assert_eq!(
            store.create_in_group(5, grouped("600519", 9_999, "满了"), NOW),
            Err(DrawingError::LimitReached)
        );
    }

    #[test]
    fn taking_a_group_leaves_the_locked_ones_and_the_trash_alone_and_putting_it_back_changes_nothing() {
        let mut store = open();
        let a = in_group(&mut store, 9, grouped("600519", 1_000, "甲"));
        let b = in_group(&mut store, 9, grouped("000001", 1_100, "乙"));
        let c = in_group(&mut store, 9, grouped("600519", 1_200, "丙"));
        let outside = in_group(&mut store, 10, grouped("600519", 1_300, "别组"));
        let own = made(&mut store, "600519", hline(1_400), Actor::Player);
        store
            .apply(
                DrawingCommand::Update {
                    id: c,
                    patch: DrawingPatch {
                        locked: Some(true),
                        ..DrawingPatch::default()
                    },
                    base_updated_us: None,
                },
                Actor::Player,
                NOW,
            )
            .unwrap();
        store.select(Some(a));
        let before = store.drawings().to_vec();
        let revision = store.revision();
        store.mark_saved();
        assert_eq!(store.groups(), [9, 10]);
        assert_eq!(
            store.group_counts(9),
            [("000001".to_string(), 1), ("600519".to_string(), 2)]
        );
        assert_eq!((store.group_len(9), store.grouped_len()), (3, 4));
        let taken = store.take_group(9);
        assert_eq!(taken.iter().map(|d| d.id).collect::<Vec<_>>(), [a, b]);
        assert!(store.trash().is_empty(), "not into the trash");
        assert_eq!(store.selected(), None, "a drawing that left cannot stay selected");
        assert!(store.is_dirty() && store.revision() > revision);
        assert!(store.get(c).is_some() && store.get(outside).is_some() && store.get(own).is_some());
        assert_eq!(store.group_len(9), 1, "the locked one is still there");
        assert!(store.take_group(404).is_empty());
        // Back as they were, ids and all, in the place of a name taken meanwhile.
        made_named(&mut store, "000001", "乙");
        let refused = store.put_group(taken);
        assert!(refused.is_empty());
        assert_eq!(store.get(a).unwrap(), before.iter().find(|d| d.id == a).unwrap());
        assert_eq!(store.get(b).unwrap().name, "乙 2");
        assert_eq!(store.get(b).unwrap().group, Some(9));
        assert_eq!(store.group_len(9), 3);
        // The same ids again are refused, and so is a store that is closed.
        let again = vec![store.get(a).unwrap().clone()];
        assert_eq!(store.put_group(again.clone()), again);
        assert_eq!(DrawingStore::default().put_group(again.clone()), again);
        // New drawings still get ids nobody had.
        let next = made(&mut store, "600519", hline(1_500), Actor::Player);
        assert!(next > own);
    }

    fn made_named(store: &mut DrawingStore, symbol: &str, name: &str) -> u64 {
        match store.apply(named(symbol, hline(2_222), name), Actor::Player, NOW) {
            Ok(Applied::Created { id, .. }) => id,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn putting_a_group_back_stops_at_the_limits_and_returns_what_did_not_fit() {
        let mut store = open();
        let ids: Vec<u64> = (0..3)
            .map(|n| in_group(&mut store, 4, grouped("600519", 1_000 + n, &format!("线{n}"))))
            .collect();
        let taken = store.take_group(4);
        assert_eq!(taken.len(), 3);
        let mut cents = 2_000;
        while store.drawings().len() < MAX_PER_SYMBOL - 1 {
            cents += 1;
            made(&mut store, "600519", hline(cents), Actor::Player);
        }
        let refused = store.put_group(taken);
        assert_eq!(refused.iter().map(|d| d.id).collect::<Vec<_>>(), &ids[1..]);
        assert!(store.get(ids[0]).is_some());
    }

    #[test]
    fn leaving_a_group_makes_the_drawing_an_ordinary_one_of_hers() {
        let mut store = open();
        let id = in_group(&mut store, 3, grouped("600519", 1_000, "留下的"));
        store.mark_saved();
        store.leave_group(id).unwrap();
        assert!(store.is_dirty());
        assert_eq!(store.get(id).unwrap().group, None);
        assert_eq!(store.get(id).unwrap().origin, Origin::Chan);
        assert!(store.take_group(3).is_empty() && store.groups().is_empty());
        store.mark_saved();
        store.leave_group(id).unwrap();
        assert!(!store.is_dirty(), "nothing changed");
        assert_eq!(store.leave_group(404), Err(DrawingError::NotFound));
    }

    #[test]
    fn a_grouped_drawing_deleted_and_brought_back_is_still_in_its_group() {
        let mut store = open();
        let id = in_group(&mut store, 6, grouped("600519", 1_000, "组内"));
        store.apply(DrawingCommand::Delete { id }, Actor::Player, NOW).unwrap();
        assert_eq!(store.trash()[0].drawing.group, Some(6));
        assert_eq!(store.group_len(6), 0);
        store.apply(undo("600519"), Actor::Player, NOW).unwrap();
        assert_eq!(store.get(id).unwrap().group, Some(6));
        assert_eq!(store.groups(), [6]);
    }
}
