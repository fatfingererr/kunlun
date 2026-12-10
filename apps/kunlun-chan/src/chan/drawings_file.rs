//! The text of the drawings file, `drawings.json`: what [`DrawingStore`] keeps of an account, the
//! drawings of every symbol, the trash of the deleted ones and the colour of the pen, in a form that
//! does not depend on the trading App's types.
//!
//! The chart's [`Geometry`] and [`ObjectStyle`] have no storage form of their own (the trading App
//! knows nothing of files), so this module holds their twins and converts both ways. A price is
//! written as the decimal text it has on screen and a time as UTC microseconds, the end of a
//! 5-minute bar. A field the file lacks takes its default and a field it does not know is ignored,
//! so a version that only adds fields reads the files of the one before. A file of another
//! [`VERSION`] is refused, and the caller keeps a copy of it before writing a new one.
//!
//! The twins of a shape and a look ([`Shape`], [`Style`]) and of a whole drawing ([`FileDrawing`])
//! are shared with the files that keep drawings of their own, so that the form of a drawing on disk
//! is written in one place.

use kunlun_client::Price;
use kunlun_trading_app::model::chart_objects::{
    Anchor, ArrowDir, Geometry, LineStyle, ObjectStyle, TextAlign, DEFAULT_TEXT_SIZE,
};
use serde::{Deserialize, Serialize};

use super::drawings::{tidy_shape, trim_trash, Drawing, DrawingStore, Origin, Trashed};

/// The version of the file's format.
pub const VERSION: u32 = 1;

/// A point of a drawing.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Point {
    time_us: i64,
    price: String,
}

/// The shape of a drawing, with the kind named in the `kind` field.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub(crate) enum Shape {
    #[serde(rename = "hline")]
    HLine { price: String },
    #[serde(rename = "vline")]
    VLine { time_us: i64 },
    #[serde(rename = "trend")]
    Trend {
        a: Point,
        b: Point,
        #[serde(default)]
        ray_left: bool,
        #[serde(default)]
        ray_right: bool,
    },
    #[serde(rename = "rect")]
    Rect { a: Point, b: Point },
    #[serde(rename = "text")]
    Text {
        at: Point,
        text: String,
        #[serde(default = "default_size")]
        size: u8,
        #[serde(default)]
        align: Align,
        #[serde(default)]
        boxed: bool,
    },
    #[serde(rename = "arrow")]
    Arrow {
        at: Point,
        #[serde(default)]
        dir: Dir,
    },
}

/// Which way an arrow points.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Dir {
    #[default]
    Up,
    Down,
    Left,
    Right,
}

fn default_size() -> u8 {
    DEFAULT_TEXT_SIZE
}

/// How a line is drawn.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Line {
    #[default]
    Solid,
    Dashed,
    Dotted,
}

/// Which point of a text lies on its anchor.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Align {
    TopLeft,
    Top,
    TopRight,
    Left,
    Center,
    Right,
    #[default]
    BottomLeft,
    Bottom,
    BottomRight,
}

/// The look of a drawing, with the price box that belongs to the horizontal line.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Style {
    #[serde(default = "default_color")]
    color: [u8; 4],
    #[serde(default = "default_width")]
    width: u8,
    #[serde(default)]
    line: Line,
    #[serde(default)]
    fill: bool,
    #[serde(default)]
    fill_alpha: u8,
    #[serde(default)]
    background: bool,
    #[serde(default = "yes")]
    show_price: bool,
}

fn default_color() -> [u8; 4] {
    [255; 4]
}

fn default_width() -> u8 {
    1
}

fn yes() -> bool {
    true
}

/// One drawing.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct FileDrawing {
    id: u64,
    symbol: String,
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    show_description: bool,
    origin: Origin,
    created_us: u64,
    updated_us: u64,
    shape: Shape,
    style: Style,
    #[serde(default)]
    locked: bool,
    #[serde(default)]
    hidden: bool,
    /// The group of an explanation the drawing belongs to; absent for a drawing of no group
    #[serde(default, skip_serializing_if = "Option::is_none")]
    group: Option<u64>,
}

/// A deleted drawing.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct FileTrashed {
    deleted_us: u64,
    by: Origin,
    drawing: FileDrawing,
}

/// How many drawings of each kind got a number in their name.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
struct Numbers {
    #[serde(default)]
    hline: u32,
    #[serde(default)]
    vline: u32,
    #[serde(default)]
    trend: u32,
    #[serde(default)]
    rect: u32,
    #[serde(default)]
    text: u32,
    #[serde(default)]
    arrow: u32,
}

/// The whole file.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct FileDoc {
    version: u32,
    #[serde(default)]
    next_id: u64,
    #[serde(default)]
    next_number: Numbers,
    /// The colour of what the player draws next; absent for the colour of each tool
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pen: Option<[u8; 3]>,
    #[serde(default)]
    objects: Vec<FileDrawing>,
    #[serde(default)]
    trash: Vec<FileTrashed>,
}

fn point(a: &Anchor) -> Point {
    Point {
        time_us: a.time_us,
        price: a.price.to_string(),
    }
}

fn anchor(p: &Point) -> Result<Anchor, String> {
    let price: Price = p
        .price
        .parse()
        .map_err(|_| format!("price {:?} is not a number", p.price))?;
    Ok(Anchor {
        time_us: p.time_us,
        price,
    })
}

fn price(text: &str) -> Result<Price, String> {
    text.parse().map_err(|_| format!("price {text:?} is not a number"))
}

pub(crate) fn shape_out(g: &Geometry) -> Shape {
    match g {
        Geometry::HLine { price } => Shape::HLine {
            price: price.to_string(),
        },
        Geometry::VLine { time_us } => Shape::VLine { time_us: *time_us },
        Geometry::Trend {
            a,
            b,
            ray_left,
            ray_right,
        } => Shape::Trend {
            a: point(a),
            b: point(b),
            ray_left: *ray_left,
            ray_right: *ray_right,
        },
        Geometry::Rect { a, b } => Shape::Rect {
            a: point(a),
            b: point(b),
        },
        Geometry::Text {
            at,
            text,
            size,
            align,
            boxed,
        } => Shape::Text {
            at: point(at),
            text: text.clone(),
            size: *size,
            align: align_out(*align),
            boxed: *boxed,
        },
        Geometry::Arrow { at, dir } => Shape::Arrow {
            at: point(at),
            dir: match dir {
                ArrowDir::Up => Dir::Up,
                ArrowDir::Down => Dir::Down,
                ArrowDir::Left => Dir::Left,
                ArrowDir::Right => Dir::Right,
            },
        },
    }
}

pub(crate) fn shape_in(s: &Shape) -> Result<Geometry, String> {
    Ok(match s {
        Shape::HLine { price: p } => Geometry::HLine { price: price(p)? },
        Shape::VLine { time_us } => Geometry::VLine { time_us: *time_us },
        Shape::Trend {
            a,
            b,
            ray_left,
            ray_right,
        } => Geometry::Trend {
            a: anchor(a)?,
            b: anchor(b)?,
            ray_left: *ray_left,
            ray_right: *ray_right,
        },
        Shape::Rect { a, b } => Geometry::Rect {
            a: anchor(a)?,
            b: anchor(b)?,
        },
        Shape::Text {
            at,
            text,
            size,
            align,
            boxed,
        } => Geometry::Text {
            at: anchor(at)?,
            text: text.clone(),
            size: *size,
            align: align_in(*align),
            boxed: *boxed,
        },
        Shape::Arrow { at, dir } => Geometry::Arrow {
            at: anchor(at)?,
            dir: match dir {
                Dir::Up => ArrowDir::Up,
                Dir::Down => ArrowDir::Down,
                Dir::Left => ArrowDir::Left,
                Dir::Right => ArrowDir::Right,
            },
        },
    })
}

fn align_out(a: TextAlign) -> Align {
    match a {
        TextAlign::TopLeft => Align::TopLeft,
        TextAlign::Top => Align::Top,
        TextAlign::TopRight => Align::TopRight,
        TextAlign::Left => Align::Left,
        TextAlign::Center => Align::Center,
        TextAlign::Right => Align::Right,
        TextAlign::BottomLeft => Align::BottomLeft,
        TextAlign::Bottom => Align::Bottom,
        TextAlign::BottomRight => Align::BottomRight,
    }
}

fn align_in(a: Align) -> TextAlign {
    match a {
        Align::TopLeft => TextAlign::TopLeft,
        Align::Top => TextAlign::Top,
        Align::TopRight => TextAlign::TopRight,
        Align::Left => TextAlign::Left,
        Align::Center => TextAlign::Center,
        Align::Right => TextAlign::Right,
        Align::BottomLeft => TextAlign::BottomLeft,
        Align::Bottom => TextAlign::Bottom,
        Align::BottomRight => TextAlign::BottomRight,
    }
}

pub(crate) fn style_out(style: &ObjectStyle, show_price: bool) -> Style {
    Style {
        color: style.rgba,
        width: style.width,
        line: match style.line {
            LineStyle::Solid => Line::Solid,
            LineStyle::Dashed => Line::Dashed,
            LineStyle::Dotted => Line::Dotted,
        },
        fill: style.fill,
        fill_alpha: style.fill_alpha,
        background: style.background,
        show_price,
    }
}

pub(crate) fn style_in(style: &Style) -> (ObjectStyle, bool) {
    let look = ObjectStyle {
        rgba: style.color,
        width: style.width,
        line: match style.line {
            Line::Solid => LineStyle::Solid,
            Line::Dashed => LineStyle::Dashed,
            Line::Dotted => LineStyle::Dotted,
        },
        fill: style.fill,
        fill_alpha: style.fill_alpha,
        background: style.background,
    };
    (look, style.show_price)
}

pub(crate) fn drawing_out(d: &Drawing) -> FileDrawing {
    FileDrawing {
        id: d.id,
        symbol: d.symbol.clone(),
        name: d.name.clone(),
        description: d.description.clone(),
        show_description: d.show_description,
        origin: d.origin,
        created_us: d.created_us,
        updated_us: d.updated_us,
        shape: shape_out(&d.shape),
        style: style_out(&d.style, d.show_price),
        locked: d.locked,
        hidden: d.hidden,
        group: d.group,
    }
}

/// The drawing of a file's entry, with its prices on the grid of the market and its widths and
/// letters in bounds; an entry that cannot be a drawing is an error.
pub(crate) fn drawing_in(f: &FileDrawing) -> Result<Drawing, String> {
    let shape = tidy_shape(shape_in(&f.shape)?, &mut Vec::new()).map_err(|e| format!("drawing {}: {e:?}", f.id))?;
    let (mut style, show_price) = style_in(&f.style);
    style.width = style
        .width
        .clamp(1, kunlun_trading_app::model::chart_objects::MAX_WIDTH);
    Ok(Drawing {
        id: f.id,
        symbol: f.symbol.clone(),
        name: f.name.clone(),
        description: f.description.clone(),
        show_description: f.show_description,
        origin: f.origin,
        created_us: f.created_us,
        updated_us: f.updated_us,
        shape,
        style,
        show_price,
        locked: f.locked,
        hidden: f.hidden,
        group: f.group,
    })
}

impl DrawingStore {
    /// The text of the file that holds the store: the drawings, the trash and the pen, ending in a
    /// newline.
    pub fn to_json(&self) -> String {
        let n = self.numbers();
        let doc = FileDoc {
            version: VERSION,
            next_id: self.next_id(),
            next_number: Numbers {
                hline: n[0],
                vline: n[1],
                trend: n[2],
                rect: n[3],
                text: n[4],
                arrow: n[5],
            },
            pen: self.pen(),
            objects: self.drawings().iter().map(drawing_out).collect(),
            trash: self
                .trash()
                .iter()
                .map(|t| FileTrashed {
                    deleted_us: t.deleted_us,
                    by: t.by,
                    drawing: drawing_out(&t.drawing),
                })
                .collect(),
        };
        let mut text = serde_json::to_string_pretty(&doc).unwrap_or_default();
        text.push('\n');
        text
    }

    /// The store of a file's text, to be put in place of an open one with
    /// [`DrawingStore::restore`]; an error names what is wrong with the file. The trash keeps the
    /// newest entries of each symbol, and the next number to hand out stays above every id in the
    /// file.
    pub fn from_json(text: &str) -> Result<DrawingStore, String> {
        let doc: FileDoc = serde_json::from_str(text).map_err(|e| e.to_string())?;
        if doc.version != VERSION {
            return Err(format!("version {} is not {VERSION}", doc.version));
        }
        let drawings = doc.objects.iter().map(drawing_in).collect::<Result<Vec<_>, _>>()?;
        let mut trash = doc
            .trash
            .iter()
            .map(|t| {
                Ok(Trashed {
                    deleted_us: t.deleted_us,
                    by: t.by,
                    drawing: drawing_in(&t.drawing)?,
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        trim_trash(&mut trash);
        let mut seen = std::collections::BTreeSet::new();
        let ids = drawings.iter().map(|d| d.id).chain(trash.iter().map(|t| t.drawing.id));
        let mut top = doc.next_id;
        for id in ids {
            if !seen.insert(id) {
                return Err(format!("id {id} is used twice"));
            }
            top = top.max(id);
        }
        let n = doc.next_number;
        Ok(DrawingStore::loaded(
            (drawings, trash),
            (top, [n.hline, n.vline, n.trend, n.rect, n.text, n.arrow]),
            doc.pen,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chan::drawings::{Actor, DrawingCommand, TRASH_MAX};

    fn price(cents: i64) -> Price {
        Price::new(cents, 2).expect("a price")
    }

    fn sample() -> DrawingStore {
        let mut store = DrawingStore::default();
        store.reset(true);
        let point = |t: i64, c: i64| Anchor {
            time_us: t,
            price: price(c),
        };
        let shapes = [
            Geometry::HLine { price: price(150_500) },
            Geometry::VLine { time_us: 5 },
            Geometry::Trend {
                a: point(1, 100),
                b: point(2, 200),
                ray_left: true,
                ray_right: false,
            },
            Geometry::Rect {
                a: point(3, 300),
                b: point(4, 400),
            },
            Geometry::Text {
                at: point(5, 500),
                text: "放量\n突破".into(),
                size: 20,
                align: TextAlign::TopRight,
                boxed: true,
            },
            Geometry::Arrow {
                at: point(6, 600),
                dir: ArrowDir::Right,
            },
        ];
        for shape in shapes {
            let cmd = DrawingCommand::Create {
                symbol: "600519".into(),
                shape,
                style: None,
                show_price: Some(false),
                name: None,
                description: Some("说明".into()),
            };
            store.apply(cmd, Actor::Chan, 7).unwrap();
        }
        store.apply(DrawingCommand::Delete { id: 2 }, Actor::Player, 9).unwrap();
        store
    }

    #[test]
    fn the_text_of_a_store_reads_back_as_the_same_drawings_trash_and_numbering() {
        let store = sample();
        let text = store.to_json();
        assert!(text.ends_with("}\n"));
        let back = DrawingStore::from_json(&text).unwrap();
        assert_eq!(back.drawings(), store.drawings());
        assert_eq!(back.trash(), store.trash());
        assert_eq!(back.to_json(), text, "writing it again changes nothing");
        assert!(text.contains("\"kind\": \"hline\"") && text.contains("\"price\": \"1505.00\""));
        assert!(text.contains("\"align\": \"top_right\"") && text.contains("\"trash\""));
        assert!(text.contains("\"kind\": \"arrow\"") && text.contains("\"dir\": \"right\""));
        // The pen is in the file once one was chosen.
        assert!(back.pen().is_none() && !text.contains("\"pen\""));
        let mut store = store;
        store.set_pen(Some([1, 20, 255]));
        let mut open = DrawingStore::default();
        open.reset(true);
        open.restore(DrawingStore::from_json(&store.to_json()).unwrap());
        assert_eq!(open.pen(), Some([1, 20, 255]));
        assert!(!open.is_dirty());
    }

    #[test]
    fn a_field_the_file_lacks_takes_its_default_and_one_it_does_not_know_is_ignored() {
        let text = r#"{
            "version": 1, "future": [1, 2],
            "objects": [{
                "id": 3, "symbol": "600519", "name": "水平线 1", "origin": "player",
                "created_us": 1, "updated_us": 2, "unknown": true,
                "shape": { "kind": "hline", "price": "10.5" },
                "style": { "color": [1, 2, 3, 255] }
            }]
        }"#;
        let store = DrawingStore::from_json(text).unwrap();
        let d = &store.drawings()[0];
        assert_eq!(d.description, "");
        assert!(!d.locked && !d.hidden && !d.show_description);
        assert!(d.show_price, "the price box is on unless the file says it is not");
        assert_eq!((d.style.width, d.style.line), (1, LineStyle::Solid));
        assert_eq!(
            d.shape,
            Geometry::HLine { price: price(1_050) },
            "on the grid of the market"
        );
        assert!(store.trash().is_empty());
        // The next id stays above the ids of the file.
        let mut open = DrawingStore::default();
        open.reset(true);
        open.restore(store);
        let cmd = DrawingCommand::Create {
            symbol: "600519".into(),
            shape: Geometry::VLine { time_us: 1 },
            style: None,
            show_price: None,
            name: None,
            description: None,
        };
        let made = open.apply(cmd, Actor::Player, 1).unwrap();
        assert!(matches!(made, crate::chan::drawings::Applied::Created { id: 4, .. }));
    }

    #[test]
    fn a_file_that_cannot_be_trusted_is_refused() {
        let one = |extra: &str| {
            format!(
                r#"{{"version": 1, "objects": [{{"id": 1, "symbol": "600519", "name": "a", "origin": "chan",
                "created_us": 1, "updated_us": 1, "shape": {{"kind": "hline", "price": "{extra}"}},
                "style": {{}}}}]}}"#
            )
        };
        assert!(DrawingStore::from_json(&one("10.00")).is_ok());
        assert!(
            DrawingStore::from_json(&one("abc")).is_err(),
            "a price that is no number"
        );
        assert!(
            DrawingStore::from_json(&one("-1.00")).is_err(),
            "a price that is not positive"
        );
        assert!(DrawingStore::from_json("garbage").is_err());
        assert!(DrawingStore::from_json(r#"{"version": 2}"#)
            .unwrap_err()
            .contains("version 2"));
        assert!(DrawingStore::from_json(r#"{"version": 1, "objects": [{"id": 1}]}"#).is_err());
        let twice = r#"{"version": 1, "objects": [
            {"id": 1, "symbol": "600519", "name": "a", "origin": "chan", "created_us": 1, "updated_us": 1,
             "shape": {"kind": "vline", "time_us": 1}, "style": {}},
            {"id": 1, "symbol": "600519", "name": "b", "origin": "chan", "created_us": 1, "updated_us": 1,
             "shape": {"kind": "vline", "time_us": 1}, "style": {}}]}"#;
        assert!(DrawingStore::from_json(twice).unwrap_err().contains("twice"));
    }

    #[test]
    fn a_trash_longer_than_the_limit_keeps_the_newest_and_a_wide_line_is_cut_to_the_widest() {
        let entry = |id: u64| {
            format!(
                r#"{{"deleted_us": {id}, "by": "player", "drawing": {{"id": {id}, "symbol": "600519", "name": "n{id}",
                "origin": "player", "created_us": 1, "updated_us": 1, "shape": {{"kind": "vline", "time_us": 1}},
                "style": {{"width": 40}}}}}}"#
            )
        };
        let list: Vec<String> = (1..=25).map(entry).collect();
        let text = format!(r#"{{"version": 1, "trash": [{}]}}"#, list.join(","));
        let store = DrawingStore::from_json(&text).unwrap();
        assert_eq!(store.trash().len(), TRASH_MAX);
        assert_eq!(store.trash()[0].drawing.id, 6);
        assert_eq!(
            store.trash()[0].drawing.style.width,
            kunlun_trading_app::model::chart_objects::MAX_WIDTH
        );
    }

    #[test]
    fn the_group_of_a_drawing_is_written_only_when_it_has_one_and_survives_the_trash() {
        let mut store = DrawingStore::default();
        store.reset(true);
        let item = |group: Option<u64>, name: &str| (group, name.to_string());
        for (group, name) in [item(Some(1_700_000_000_000_000), "组内"), item(None, "组外")] {
            match group {
                Some(group) => {
                    let spec = crate::chan::drawings::GroupedDrawing {
                        symbol: "600519".into(),
                        shape: Geometry::HLine { price: price(1_000) },
                        style: kunlun_trading_app::ui::chart_objects::default_style(
                            kunlun_trading_app::model::chart_objects::DrawTool::HLine,
                        ),
                        show_price: true,
                        name,
                    };
                    store.create_in_group(group, spec, 3).unwrap();
                }
                None => {
                    let cmd = DrawingCommand::Create {
                        symbol: "600519".into(),
                        shape: Geometry::HLine { price: price(2_000) },
                        style: None,
                        show_price: None,
                        name: Some(name),
                        description: None,
                    };
                    store.apply(cmd, Actor::Chan, 3).unwrap();
                }
            }
        }
        store.apply(DrawingCommand::Delete { id: 1 }, Actor::Player, 4).unwrap();
        let text = store.to_json();
        assert_eq!(
            text.matches("\"group\"").count(),
            1,
            "only the grouped drawing, which is in the trash"
        );
        let back = DrawingStore::from_json(&text).unwrap();
        assert_eq!(back.trash()[0].drawing.group, Some(1_700_000_000_000_000));
        assert_eq!(back.drawings()[0].group, None);
        assert_eq!(back.drawings(), store.drawings());
        assert_eq!(back.trash(), store.trash());
        assert_eq!(back.to_json(), text);
        // A file of before has no such field and reads as drawings of no group.
        let old = r#"{"version": 1, "objects": [{"id": 1, "symbol": "600519", "name": "a", "origin": "chan",
            "created_us": 1, "updated_us": 1, "shape": {"kind": "vline", "time_us": 1}, "style": {}}]}"#;
        assert_eq!(DrawingStore::from_json(old).unwrap().drawings()[0].group, None);
    }
}
