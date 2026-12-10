//! Objects a host asks the chart to draw and lets the player edit with the pointer: lines,
//! rectangles, arrows and text anchored to times and prices.
//!
//! The layer is empty unless a host fills it, and an empty layer leaves the chart exactly as it is
//! drawn without one: nothing is drawn, no input is taken and no key is used. The host owns the
//! objects (ids, names, limits, saving); the layer holds the list it was given, draws the objects
//! of the chart's symbol, and reports what the pointer did as [`ObjectEvent`]s the host takes with
//! [`ChartObjects::take_events`] and applies. The layer carries no text of its own for the player.
//!
//! An object is placed by absolute times and prices, never by a position on the axis: the axis
//! changes with every load, so a time is the end of a 5-minute bar (UTC microseconds, like a bar's
//! `bar_end_us`) and a price is a decimal [`Price`]. [`DaysAxis::position_at`] says where a time
//! falls on the axis.
//!
//! Nothing here depends on egui; the drawing is in [`crate::ui::chart_objects`].

use kunlun_client::Price;

use crate::model::chart::{shift_slots, tick_price, value_at, DaysAxis, Placement, BAR_MINUTES};
use crate::model::input::CNA_PRICE_SCALE;

/// The host's id of an object.
pub type ObjectId = u64;

/// Widest line of an object in pixels.
pub const MAX_WIDTH: u8 = 5;

/// The id the layer gives the draft of an object that does not exist yet.
pub const SKETCH_ID: ObjectId = ObjectId::MAX;

/// Height of the letters of a new text.
pub const DEFAULT_TEXT_SIZE: u8 = 13;

/// A point of an object: the end of a 5-minute bar (UTC microseconds) and a price.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Anchor {
    /// End of the bar the point lies on
    pub time_us: i64,
    /// Where the point lies
    pub price: Price,
}

/// What an object is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObjectKind {
    /// A horizontal line across the plot
    HLine,
    /// A vertical line across the plot
    VLine,
    /// A line through two points, optionally running on past them
    Trend,
    /// A rectangle between two opposite corners, optionally filled
    Rect,
    /// A text at a point
    Text,
    /// An arrow at a point
    Arrow,
}

/// Which way an arrow points.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ArrowDir {
    /// Up: the arrow lies below its point
    #[default]
    Up,
    /// Down: the arrow lies above its point
    Down,
    /// To the left: the arrow lies right of its point
    Left,
    /// To the right: the arrow lies left of its point
    Right,
}

/// The shape of an object and where its points lie.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Geometry {
    /// A horizontal line at `price`
    HLine {
        /// Where the line lies
        price: Price,
    },
    /// A vertical line at the bar ending at `time_us`
    VLine {
        /// End of the bar the line lies on
        time_us: i64,
    },
    /// A line through `a` and `b`; it runs on to the left of its left point with `ray_left` and to
    /// the right of its right point with `ray_right`, whichever of the two points lies where
    Trend {
        /// First point
        a: Anchor,
        /// Second point
        b: Anchor,
        /// Whether the line runs on to the left of its left point
        ray_left: bool,
        /// Whether the line runs on to the right of its right point
        ray_right: bool,
    },
    /// A rectangle with opposite corners `a` and `b`, given in any order
    Rect {
        /// One corner
        a: Anchor,
        /// The opposite corner
        b: Anchor,
    },
    /// A text placed by `align` against `at`
    Text {
        /// The point the text is placed against
        at: Anchor,
        /// The text, lines separated by `\n`
        text: String,
        /// Height of the letters in points
        size: u8,
        /// Which point of the text lies on `at`
        align: TextAlign,
        /// Whether the text has a box around it
        boxed: bool,
    },
    /// An arrow like a fill's whose tip lies just off `at`, on the side it comes from
    Arrow {
        /// The point the arrow points at
        at: Anchor,
        /// Which way it points
        dir: ArrowDir,
    },
}

impl Geometry {
    /// What the geometry is.
    pub fn kind(&self) -> ObjectKind {
        match self {
            Self::HLine { .. } => ObjectKind::HLine,
            Self::VLine { .. } => ObjectKind::VLine,
            Self::Trend { .. } => ObjectKind::Trend,
            Self::Rect { .. } => ObjectKind::Rect,
            Self::Text { .. } => ObjectKind::Text,
            Self::Arrow { .. } => ObjectKind::Arrow,
        }
    }

    /// The times the geometry has to place on the axis: none for a horizontal line, the points'
    /// times for the others.
    pub fn times(&self) -> Vec<i64> {
        match self {
            Self::HLine { .. } => Vec::new(),
            Self::VLine { time_us } => vec![*time_us],
            Self::Trend { a, b, .. } | Self::Rect { a, b } => vec![a.time_us, b.time_us],
            Self::Text { at, .. } | Self::Arrow { at, .. } => vec![at.time_us],
        }
    }

    /// The geometry a new object of `tool` gets from the point `a` and, for the tools that take
    /// two, the second point `b` (which a one-point tool ignores). A new text has no words yet; the
    /// host gives it some.
    pub fn of_tool(tool: DrawTool, a: Anchor, b: Anchor) -> Self {
        match tool {
            DrawTool::HLine => Self::HLine { price: a.price },
            DrawTool::VLine => Self::VLine { time_us: a.time_us },
            DrawTool::Trend => Self::Trend {
                a,
                b,
                ray_left: false,
                ray_right: false,
            },
            DrawTool::Rect | DrawTool::FilledRect => Self::Rect { a, b },
            DrawTool::Text => Self::Text {
                at: a,
                text: String::new(),
                size: DEFAULT_TEXT_SIZE,
                align: TextAlign::default(),
                boxed: false,
            },
            DrawTool::Arrow(dir) => Self::Arrow { at: a, dir },
        }
    }

    /// The geometry moved by `slots` 5-minute bar slots to the right (to the left when negative)
    /// and `value` in price (down when negative): a horizontal line moves only in price, a vertical
    /// line only in time. A price that cannot be moved that far stays where it is.
    pub fn translated(&self, slots: i64, value: f64) -> Self {
        let time = |t: i64| shift_slots(t, slots);
        let price = |p: Price| tick_price(price_value(p) + value, CNA_PRICE_SCALE).unwrap_or(p);
        let point = |a: &Anchor| Anchor {
            time_us: time(a.time_us),
            price: price(a.price),
        };
        match self {
            Self::HLine { price: p } => Self::HLine { price: price(*p) },
            Self::VLine { time_us } => Self::VLine {
                time_us: time(*time_us),
            },
            Self::Trend {
                a,
                b,
                ray_left,
                ray_right,
            } => Self::Trend {
                a: point(a),
                b: point(b),
                ray_left: *ray_left,
                ray_right: *ray_right,
            },
            Self::Rect { a, b } => Self::Rect {
                a: point(a),
                b: point(b),
            },
            Self::Text {
                at,
                text,
                size,
                align,
                boxed,
            } => Self::Text {
                at: point(at),
                text: text.clone(),
                size: *size,
                align: *align,
                boxed: *boxed,
            },
            Self::Arrow { at, dir } => Self::Arrow {
                at: point(at),
                dir: *dir,
            },
        }
    }

    /// The geometry with its handle number `handle` put on `to`. A trend line has handle 0 on `a`
    /// and 1 on `b`; a rectangle has 0 at its upper left corner and then 1 upper right, 2 lower
    /// right and 3 lower left, the opposite corner staying where it is. `None` for a geometry
    /// without handles or a handle it does not have.
    pub fn reshaped(&self, handle: usize, to: Anchor) -> Option<Self> {
        match (self, handle) {
            (
                Self::Trend {
                    b, ray_left, ray_right, ..
                },
                0,
            ) => Some(Self::Trend {
                a: to,
                b: *b,
                ray_left: *ray_left,
                ray_right: *ray_right,
            }),
            (
                Self::Trend {
                    a, ray_left, ray_right, ..
                },
                1,
            ) => Some(Self::Trend {
                a: *a,
                b: to,
                ray_left: *ray_left,
                ray_right: *ray_right,
            }),
            (Self::Rect { a, b }, 0..=3) => {
                let (left, right) = (a.time_us.min(b.time_us), a.time_us.max(b.time_us));
                let (low, high) = if price_value(a.price) <= price_value(b.price) {
                    (a.price, b.price)
                } else {
                    (b.price, a.price)
                };
                // The corners in handle order: upper left, upper right, lower right, lower left.
                let corners = [(left, high), (right, high), (right, low), (left, low)];
                let (time_us, price) = corners[(handle + 2) % 4];
                Some(Self::Rect {
                    a: to,
                    b: Anchor { time_us, price },
                })
            }
            _ => None,
        }
    }
}

/// The price as a number, for arithmetic on screen values.
pub fn price_value(p: Price) -> f64 {
    p.mantissa as f64 / 10f64.powi(i32::from(p.scale))
}

/// How a line is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LineStyle {
    /// Unbroken
    #[default]
    Solid,
    /// Dashes
    Dashed,
    /// Dots
    Dotted,
}

/// Which of its nine points a text lies on its anchor with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TextAlign {
    /// Upper left corner
    TopLeft,
    /// Middle of the top edge
    Top,
    /// Upper right corner
    TopRight,
    /// Middle of the left edge
    Left,
    /// Centre
    Center,
    /// Middle of the right edge
    Right,
    /// Lower left corner
    #[default]
    BottomLeft,
    /// Middle of the bottom edge
    Bottom,
    /// Lower right corner
    BottomRight,
}

/// How an object looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ObjectStyle {
    /// Colour of the line, the text or the arrow, straight (not premultiplied) RGBA
    pub rgba: [u8; 4],
    /// Width of the line in pixels, 1 to [`MAX_WIDTH`]; of an arrow, its size in the same steps
    pub width: u8,
    /// How the line is drawn
    pub line: LineStyle,
    /// Whether a rectangle is filled
    pub fill: bool,
    /// Opacity of a rectangle's fill, which has the colour's RGB: 0 clear, 255 solid
    pub fill_alpha: u8,
    /// Whether the object lies under the candles instead of over them
    pub background: bool,
}

/// One object on the chart of `symbol`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChartObject {
    /// The host's id
    pub id: ObjectId,
    /// The symbol whose chart shows the object
    pub symbol: String,
    /// The shape and the points
    pub geometry: Geometry,
    /// The look
    pub style: ObjectStyle,
    /// A text drawn beside a line (at its right end) or an arrow (at its right) or in a rectangle's
    /// upper left corner
    pub label: Option<String>,
    /// Whether a horizontal line has its price in a box on the price axis
    pub show_price: bool,
    /// Whether the pointer can pick and drag the object; a locked object is only drawn
    pub selectable: bool,
}

impl ChartObject {
    /// Whether every time of the object lies on the axis or can be put at its edge: no time is
    /// before the axis's first day. Such an object is drawn; the others are not.
    pub fn is_placeable(&self, axis: &DaysAxis) -> bool {
        self.geometry
            .times()
            .into_iter()
            .all(|t| !matches!(axis.position_at(t), Placement::Before))
    }
}

/// The tools of a host's drawing strip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrawTool {
    /// An unfilled rectangle
    Rect,
    /// A filled rectangle
    FilledRect,
    /// A horizontal line
    HLine,
    /// A vertical line
    VLine,
    /// A trend line
    Trend,
    /// A text
    Text,
    /// An arrow that points the way given
    Arrow(ArrowDir),
}

/// What the pointer did on the chart, for the host to apply.
#[derive(Debug, Clone, PartialEq)]
pub enum ObjectEvent {
    /// A new object; the host gives it an id and a name and sets it back
    Created {
        /// The tool that made it
        tool: DrawTool,
        /// The symbol of the chart it was made on
        symbol: String,
        /// Its shape and points
        geometry: Geometry,
    },
    /// An object was moved or reshaped; sent once, on release
    Changed {
        /// The object
        id: ObjectId,
        /// Its new shape and points
        geometry: Geometry,
    },
    /// The selection changed to an object, or to none
    Selected(Option<ObjectId>),
    /// The player asked for the object's properties
    OpenProperties {
        /// The object
        id: ObjectId,
    },
    /// The player right clicked an object
    ContextMenu {
        /// The object
        id: ObjectId,
        /// Where the pointer was in screen points
        at: (f32, f32),
    },
    /// The tool ended: an object was made, or the player gave up
    ToolDone,
}

/// Where the chart drew its plot in a frame and which times and prices it showed: what turns a
/// pointer position into a time and a price, and an object into pixels, one frame later.
#[derive(Debug, Clone, PartialEq)]
pub struct Projection {
    /// The symbol of the chart
    pub symbol: String,
    /// The plot's left, top, right and bottom edge in screen points
    pub plot: [f32; 4],
    /// The time axis of the shown days
    pub axis: DaysAxis,
    /// Axis position at the plot's left edge
    pub from: f64,
    /// Pixels per axis minute
    pub px_per_minute: f64,
    /// Price at the plot's bottom
    pub lo: f64,
    /// Price at the plot's top
    pub hi: f64,
}

impl Projection {
    /// Whether the plot has a time scale.
    fn scaled(&self) -> bool {
        self.px_per_minute.is_finite() && self.px_per_minute > 0.0
    }

    /// The end of the bar slot under screen x `x`; `None` before the axis's first day or when the
    /// plot has no scale.
    pub fn time_at_x(&self, x: f32) -> Option<i64> {
        if !self.scaled() {
            return None;
        }
        self.axis
            .time_at(self.from + f64::from(x - self.plot[0]) / self.px_per_minute)
    }

    /// The price at screen height `y`, rounded to the A-share tick; `y` is kept on the plot.
    pub fn price_at_y(&self, y: f32) -> Option<Price> {
        tick_price(
            value_at(y, self.plot[1], self.plot[3], self.lo, self.hi),
            CNA_PRICE_SCALE,
        )
    }

    /// The point of the chart under the screen position `(x, y)`.
    pub fn anchor_at(&self, (x, y): (f32, f32)) -> Option<Anchor> {
        Some(Anchor {
            time_us: self.time_at_x(x)?,
            price: self.price_at_y(y)?,
        })
    }

    /// How many bar slots a horizontal move of `dx` screen points is, rounded to the nearest.
    pub fn slots_of(&self, dx: f32) -> i64 {
        if !self.scaled() {
            return 0;
        }
        (f64::from(dx) / self.px_per_minute / f64::from(BAR_MINUTES)).round() as i64
    }

    /// How much price a vertical move of `dy` screen points is (a move down is a fall).
    pub fn value_of(&self, dy: f32) -> f64 {
        let height = f64::from(self.plot[3] - self.plot[1]);
        if height <= 0.0 {
            return 0.0;
        }
        -f64::from(dy) * (self.hi - self.lo) / height
    }
}

/// What the pointer is doing on the chart between frames.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum Gesture {
    /// Nothing
    #[default]
    Idle,
    /// The button went down with a tool picked: at the point `a`, `press` on the screen; the
    /// object is made when it goes up, from `a` to where the pointer is then once it moved
    /// ([`Gesture::WaitingSecond`] when it did not)
    Creating {
        /// The tool
        tool: DrawTool,
        /// Where the button went down
        a: Anchor,
        /// The same in screen points
        press: (f32, f32),
        /// Whether the pointer moved far enough since for a drag
        moved: bool,
    },
    /// A two-point tool has its first point and waits for the second click
    WaitingSecond {
        /// The tool
        tool: DrawTool,
        /// The first point
        a: Anchor,
        /// Whether the button of the second click is down
        down: bool,
    },
    /// An object is dragged by its body
    Moving {
        /// The object
        id: ObjectId,
        /// Where the button went down
        press: (f32, f32),
        /// The geometry then
        start: Geometry,
        /// Whether the pointer moved far enough since for a drag
        moved: bool,
    },
    /// A handle of the selected object is dragged
    Reshaping {
        /// The object
        id: ObjectId,
        /// The handle ([`Geometry::reshaped`])
        handle: usize,
        /// The geometry before
        start: Geometry,
        /// Whether the pointer moved at all since
        moved: bool,
    },
}

/// The objects a host asks the chart to draw, with the tool, the selection and the draft the host
/// shows, what the pointer is doing and the events it made.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ChartObjects {
    objects: Vec<ChartObject>,
    revision: u64,
    tool: Option<DrawTool>,
    pen: Option<[u8; 3]>,
    selected: Option<ObjectId>,
    preview: Option<ChartObject>,
    events: Vec<ObjectEvent>,
    claimed_secondary: bool,
    gesture: Gesture,
    sketch: Option<ChartObject>,
    projection: Option<Projection>,
    secondary_press: Option<Option<ObjectId>>,
}

impl ChartObjects {
    /// Replaces the objects with `objects`. The revision grows when they differ from the ones held.
    pub fn set(&mut self, objects: Vec<ChartObject>) {
        if self.objects != objects {
            self.objects = objects;
            self.revision += 1;
        }
    }

    /// Counts the changes `set` made, so a host can tell whether the layer holds what it last
    /// gave.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Whether the layer has nothing to draw and nothing in hand: no object, no tool, no draft and
    /// no gesture of the pointer.
    pub fn is_empty(&self) -> bool {
        self.objects.is_empty()
            && self.tool.is_none()
            && self.preview.is_none()
            && self.sketch.is_none()
            && self.gesture == Gesture::Idle
    }

    /// Every object, in the order they were set.
    pub fn objects(&self) -> &[ChartObject] {
        &self.objects
    }

    /// The object with `id`.
    pub fn get(&self, id: ObjectId) -> Option<&ChartObject> {
        self.objects.iter().find(|o| o.id == id)
    }

    /// The objects of `symbol`, in the order they were set.
    pub fn of<'a>(&'a self, symbol: &'a str) -> impl Iterator<Item = &'a ChartObject> + 'a {
        self.objects.iter().filter(move |o| o.symbol == symbol)
    }

    /// What the chart of `symbol` draws, in the order they were set: its objects, each in the place
    /// of the draft that has its id (the sketch of the pointer over the host's draft), and the
    /// drafts that no object has the id of after them.
    pub fn drawn<'a>(&'a self, symbol: &str) -> Vec<&'a ChartObject> {
        let drafts: Vec<&ChartObject> = self
            .preview
            .iter()
            .chain(self.sketch.iter())
            .filter(|d| d.symbol == symbol)
            .collect();
        let mut out: Vec<&ChartObject> = self
            .objects
            .iter()
            .filter(|o| o.symbol == symbol)
            .map(|o| drafts.iter().rev().find(|d| d.id == o.id).copied().unwrap_or(o))
            .collect();
        for d in drafts {
            if self.get(d.id).is_none() {
                match out.iter().position(|o| o.id == d.id) {
                    Some(at) => out[at] = d,
                    None => out.push(d),
                }
            }
        }
        out
    }

    /// Picks the tool the next pointer gesture on the chart draws with, or none.
    pub fn set_tool(&mut self, tool: Option<DrawTool>) {
        self.tool = tool;
    }

    /// The tool picked.
    pub fn tool(&self) -> Option<DrawTool> {
        self.tool
    }

    /// Sets the colour (RGB) the draft of a new object is drawn in, or none for the colour of its
    /// tool. It changes nothing while no object is being made.
    pub fn set_pen(&mut self, pen: Option<[u8; 3]>) {
        self.pen = pen;
    }

    /// The colour the draft of a new object is drawn in; `None` is the colour of its tool.
    pub fn pen(&self) -> Option<[u8; 3]> {
        self.pen
    }

    /// Selects the object with `id`, or none. The chart shows the handles of the selected object.
    pub fn select(&mut self, id: Option<ObjectId>) {
        self.selected = id;
    }

    /// The selected object.
    pub fn selected(&self) -> Option<ObjectId> {
        self.selected
    }

    /// Shows `draft` instead of the object with its id (or as one more object when none has it),
    /// or stops showing a draft with `None`.
    pub fn set_preview(&mut self, draft: Option<ChartObject>) {
        self.preview = draft;
    }

    /// The draft shown.
    pub fn preview(&self) -> Option<&ChartObject> {
        self.preview.as_ref()
    }

    /// Records what the pointer did, for the host.
    pub fn emit(&mut self, event: ObjectEvent) {
        self.events.push(event);
    }

    /// Takes the events recorded since the last call, oldest first. The draft of a finished gesture
    /// is dropped with them: the host sets the result next, or leaves the object as it was.
    pub fn take_events(&mut self) -> Vec<ObjectEvent> {
        if self.gesture == Gesture::Idle {
            self.sketch = None;
        }
        std::mem::take(&mut self.events)
    }

    /// Whether the layer holds the right button's press or click of the frame drawn last: the
    /// button went down on an object (or with a tool picked) and the chart neither put a price into
    /// the order form nor left the click to the host. It is set when the button goes down and stays
    /// until the frame after the click, so that a host that reads clicks before it draws the chart
    /// can still tell.
    pub fn claimed_secondary(&self) -> bool {
        self.claimed_secondary
    }

    /// Records whether the layer holds the right button's press or click.
    pub fn set_claimed_secondary(&mut self, claimed: bool) {
        self.claimed_secondary = claimed;
    }

    /// What the pointer is doing.
    pub fn gesture(&self) -> &Gesture {
        &self.gesture
    }

    /// Sets what the pointer is doing.
    pub fn set_gesture(&mut self, gesture: Gesture) {
        self.gesture = gesture;
    }

    /// The pointer's own draft: the object being made or dragged.
    pub fn sketch(&self) -> Option<&ChartObject> {
        self.sketch.as_ref()
    }

    /// Sets the pointer's own draft.
    pub fn set_sketch(&mut self, sketch: Option<ChartObject>) {
        self.sketch = sketch;
    }

    /// Where the chart was drawn in the last frame; `None` before a frame with something to
    /// interact with.
    pub fn projection(&self) -> Option<&Projection> {
        self.projection.as_ref()
    }

    /// Takes where the chart was drawn out of the layer, so that the pointer can read it while it
    /// changes the layer.
    pub fn take_projection(&mut self) -> Option<Projection> {
        self.projection.take()
    }

    /// Records where the chart was drawn, for the next frame's pointer.
    pub fn set_projection(&mut self, projection: Option<Projection>) {
        self.projection = projection;
    }

    /// What the right button went down on: `Some(Some(id))` an object, `Some(None)` the chart with a
    /// tool picked, `None` nothing the layer takes.
    pub fn secondary_press(&self) -> Option<Option<ObjectId>> {
        self.secondary_press
    }

    /// Sets what the right button went down on.
    pub fn set_secondary_press(&mut self, press: Option<Option<ObjectId>>) {
        self.secondary_press = press;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn price(cents: i64) -> Price {
        Price::new(cents, 2).expect("a price")
    }

    fn anchor(time_us: i64, cents: i64) -> Anchor {
        Anchor {
            time_us,
            price: price(cents),
        }
    }

    fn style() -> ObjectStyle {
        ObjectStyle {
            rgba: [10, 20, 30, 255],
            width: 1,
            line: LineStyle::Solid,
            fill: false,
            fill_alpha: 0,
            background: false,
        }
    }

    fn object(id: ObjectId, symbol: &str, geometry: Geometry) -> ChartObject {
        ChartObject {
            id,
            symbol: symbol.into(),
            geometry,
            style: style(),
            label: None,
            show_price: false,
            selectable: true,
        }
    }

    fn hline(id: ObjectId, symbol: &str, cents: i64) -> ChartObject {
        object(id, symbol, Geometry::HLine { price: price(cents) })
    }

    #[test]
    fn a_new_layer_is_empty_and_takes_nothing() {
        let mut layer = ChartObjects::default();
        assert!(layer.is_empty());
        assert_eq!((layer.revision(), layer.tool(), layer.selected()), (0, None, None));
        assert!(layer.objects().is_empty() && layer.of("600519").next().is_none());
        assert!(layer.drawn("600519").is_empty() && layer.preview().is_none());
        assert!(layer.take_events().is_empty() && !layer.claimed_secondary());
    }

    #[test]
    fn the_layer_is_not_empty_with_an_object_a_tool_or_a_draft() {
        let mut layer = ChartObjects::default();
        layer.set(vec![hline(1, "600519", 150_000)]);
        assert!(!layer.is_empty());
        layer.set(Vec::new());
        assert!(layer.is_empty());
        layer.set_tool(Some(DrawTool::Trend));
        assert!(!layer.is_empty());
        layer.set_tool(None);
        layer.set_preview(Some(hline(1, "600519", 150_000)));
        assert!(!layer.is_empty());
        layer.set_preview(None);
        assert!(layer.is_empty());
        // The colour of what is drawn next is nothing to draw.
        layer.set_pen(Some([1, 2, 3]));
        assert!(layer.is_empty());
        assert_eq!(layer.pen(), Some([1, 2, 3]));
    }

    #[test]
    fn setting_replaces_the_objects_and_the_revision_counts_the_changes() {
        let mut layer = ChartObjects::default();
        layer.set(vec![hline(1, "600519", 150_000), hline(2, "000001", 1_100)]);
        assert_eq!(layer.revision(), 1);
        layer.set(vec![hline(1, "600519", 150_000), hline(2, "000001", 1_100)]);
        assert_eq!(layer.revision(), 1, "the same objects change nothing");
        layer.set(vec![hline(2, "000001", 1_100)]);
        assert_eq!((layer.revision(), layer.objects().len()), (2, 1));
        assert!(layer.get(1).is_none() && layer.get(2).is_some());
        layer.set(Vec::new());
        assert_eq!((layer.revision(), layer.objects().len()), (3, 0));
    }

    #[test]
    fn the_objects_of_a_symbol_come_back_in_the_order_they_were_set() {
        let mut layer = ChartObjects::default();
        layer.set(vec![
            hline(1, "600519", 150_000),
            hline(2, "000001", 1_100),
            hline(3, "600519", 151_000),
        ]);
        let ids: Vec<ObjectId> = layer.of("600519").map(|o| o.id).collect();
        assert_eq!(ids, [1, 3]);
        assert_eq!(layer.of("300750").count(), 0);
        let drawn: Vec<ObjectId> = layer.drawn("600519").iter().map(|o| o.id).collect();
        assert_eq!(drawn, [1, 3]);
    }

    #[test]
    fn a_draft_takes_the_place_of_its_object_or_comes_after_the_others() {
        let mut layer = ChartObjects::default();
        layer.set(vec![hline(1, "600519", 150_000), hline(2, "600519", 151_000)]);
        layer.set_preview(Some(hline(1, "600519", 149_000)));
        let drawn = layer.drawn("600519");
        let prices: Vec<Geometry> = drawn.iter().map(|o| o.geometry.clone()).collect();
        assert_eq!(
            prices,
            [
                Geometry::HLine { price: price(149_000) },
                Geometry::HLine { price: price(151_000) }
            ]
        );
        assert_eq!(
            layer.get(1).unwrap().geometry,
            Geometry::HLine { price: price(150_000) }
        );
        // A draft of an object the host does not hold yet is one more object of its symbol.
        layer.set_preview(Some(hline(9, "600519", 148_000)));
        let ids: Vec<ObjectId> = layer.drawn("600519").iter().map(|o| o.id).collect();
        assert_eq!(ids, [1, 2, 9]);
        assert!(layer.drawn("000001").is_empty(), "not on another symbol's chart");
        // A draft of another symbol changes nothing here, even with the id of an object of this one.
        layer.set_preview(Some(hline(1, "000001", 1_000)));
        let drawn = layer.drawn("600519");
        let prices: Vec<Geometry> = drawn.iter().map(|o| o.geometry.clone()).collect();
        assert_eq!(
            prices,
            [
                Geometry::HLine { price: price(150_000) },
                Geometry::HLine { price: price(151_000) }
            ]
        );
    }

    #[test]
    fn events_are_taken_once_oldest_first() {
        let mut layer = ChartObjects::default();
        layer.emit(ObjectEvent::Selected(Some(4)));
        layer.emit(ObjectEvent::ToolDone);
        assert_eq!(
            layer.take_events(),
            [ObjectEvent::Selected(Some(4)), ObjectEvent::ToolDone]
        );
        assert!(layer.take_events().is_empty());
    }

    #[test]
    fn the_tool_the_selection_and_the_claim_are_kept_until_changed() {
        let mut layer = ChartObjects::default();
        layer.set_tool(Some(DrawTool::FilledRect));
        layer.select(Some(7));
        layer.set_claimed_secondary(true);
        assert_eq!(
            (layer.tool(), layer.selected(), layer.claimed_secondary()),
            (Some(DrawTool::FilledRect), Some(7), true)
        );
        layer.set_tool(None);
        layer.select(None);
        layer.set_claimed_secondary(false);
        assert_eq!(
            (layer.tool(), layer.selected(), layer.claimed_secondary()),
            (None, None, false)
        );
    }

    #[test]
    fn a_geometry_knows_its_kind_and_the_times_it_places() {
        let (a, b) = (anchor(100, 10), anchor(200, 20));
        let text = Geometry::Text {
            at: a,
            text: "t".into(),
            size: 13,
            align: TextAlign::default(),
            boxed: false,
        };
        let cases = [
            (Geometry::HLine { price: price(5) }, ObjectKind::HLine, vec![]),
            (Geometry::VLine { time_us: 300 }, ObjectKind::VLine, vec![300]),
            (
                Geometry::Trend {
                    a,
                    b,
                    ray_left: false,
                    ray_right: true,
                },
                ObjectKind::Trend,
                vec![100, 200],
            ),
            (Geometry::Rect { a: b, b: a }, ObjectKind::Rect, vec![200, 100]),
            (text, ObjectKind::Text, vec![100]),
            (
                Geometry::Arrow {
                    at: a,
                    dir: ArrowDir::Left,
                },
                ObjectKind::Arrow,
                vec![100],
            ),
        ];
        for (geometry, kind, times) in cases {
            assert_eq!((geometry.kind(), geometry.times()), (kind, times));
        }
        assert_eq!(ArrowDir::default(), ArrowDir::Up);
        assert_eq!(TextAlign::default(), TextAlign::BottomLeft);
        assert_eq!(LineStyle::default(), LineStyle::Solid);
    }

    #[test]
    fn an_arrow_is_made_where_it_points_and_keeps_its_way_when_it_is_moved() {
        // The ends of the first two bars of a day, 09:35 and 09:40 in Shanghai.
        let (a, b) = (anchor(5_700_000_000, 1_000), anchor(6_000_000_000, 2_000));
        for dir in [ArrowDir::Up, ArrowDir::Down, ArrowDir::Left, ArrowDir::Right] {
            let arrow = Geometry::of_tool(DrawTool::Arrow(dir), a, b);
            assert_eq!(arrow, Geometry::Arrow { at: a, dir }, "one point is enough");
            let Geometry::Arrow { at, dir: kept } = arrow.translated(0, 1.5) else {
                panic!("still an arrow")
            };
            assert_eq!((at, kept), (anchor(5_700_000_000, 1_150), dir));
            assert_eq!(arrow.reshaped(0, b), None, "it has no handles");
        }
    }
}
