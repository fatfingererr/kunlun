//! Her drawing tools, carried out on the window's thread.
//!
//! The tools (see [`crate::brain::tools`]) hand their name and arguments to the window, which owns
//! the drawings; [`run`] reads the arguments, makes the [`DrawingCommand`] they mean and applies it
//! to the store as [`Actor::Chan`], the same way the pointer and the dialogs reach the store as the
//! player, so that the limits, the locks and the trash are the store's alone. What comes back is the
//! JSON the model reads. What she changed is also returned as sentences ([`Told`]) for the window to
//! put in the messages and the journal; the player sees every change of hers there.
//!
//! Times are written `YYYY-MM-DD HH:MM` in Shanghai time and mean the end of the 5-minute bar; a bare
//! `HH:MM` is that time on the newest trading day the chart shows (on a weekend, the last weekday),
//! the day the times of `get_market` belong to. A time that is not a bar of a shown day is kept as
//! written and a note says where the chart draws it. Prices are decimal strings, put on the 0.01
//! grid. A drawing she makes is in her colour unless she names one.

use kunlun_client::Price;
use kunlun_trading_app::model::chart::{day_date, day_number, weekday_index, weekdays_back, DaysAxis, Placement};
use kunlun_trading_app::model::chart::{SnapReason, MAX_CHART_DAYS};
use kunlun_trading_app::model::chart_objects::{
    Anchor, ArrowDir, DrawTool, Geometry, LineStyle, ObjectKind, ObjectStyle, TextAlign, MAX_WIDTH,
};
use kunlun_trading_app::ui::chart_objects::default_style;
use serde_json::{json, Map, Value};

use super::drawings::{Actor, Applied, Drawing, DrawingCommand, DrawingError, DrawingPatch, DrawingStore, Origin};
use super::layers::PLAN_RGB;
use crate::brain::tools::ToolError;
use crate::i18n::{fill, ZH};
use crate::ui::drawing_dialog::{format_time, parse_time};

/// The most drawings a listing returns.
pub const LIST_MAX: usize = 100;
/// The most operations of one batch.
pub const BATCH_MAX: usize = 20;
/// What a kind that does not exist is told.
const KIND_HINT: &str = "kind 要是 hline、vline、trend、rect、text 或 arrow";
/// The opacity of the fill of a rectangle she fills, in percent, when she names none.
const FILL_PERCENT: u8 = 20;

/// What the tools need of the window besides the store.
pub struct Env<'a> {
    /// The chart's time axis: which days it shows
    pub axis: DaysAxis,
    /// The Shanghai calendar day of the moment, `YYYYMMDD`
    pub today: u32,
    /// The short name of a symbol
    pub stock_name: &'a dyn Fn(&str) -> Option<String>,
    /// Whether a symbol exists; a symbol is taken as existing while the instrument master is unknown
    pub known: &'a dyn Fn(&str) -> bool,
}

/// One thing she did that the player is told in the messages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Told {
    /// The symbol it is about
    pub symbol: String,
    /// What she did, in a sentence
    pub text: String,
}

/// What a tool call came to: the answer for the model and what to tell the player.
#[derive(Debug)]
pub struct Outcome {
    /// The JSON the model reads, or why it got none
    pub result: Result<Value, ToolError>,
    /// What she changed, oldest first
    pub told: Vec<Told>,
}

/// Carries out the drawing tool `tool` with `args` on `store` for her at `now_us`.
pub fn run(tool: &str, args: &Value, store: &mut DrawingStore, env: &Env<'_>, now_us: u64) -> Outcome {
    let mut told = Vec::new();
    let result = exec(tool, args, store, env, now_us, &mut told);
    Outcome { result, told }
}

fn exec(
    tool: &str,
    args: &Value,
    store: &mut DrawingStore,
    env: &Env<'_>,
    now_us: u64,
    told: &mut Vec<Told>,
) -> Result<Value, ToolError> {
    match tool {
        "list_chart_objects" => list(args, store, now_us),
        "get_chart_object" => {
            let id = id_arg(args)?;
            match store.apply(DrawingCommand::Get { id }, Actor::Chan, now_us) {
                Ok(Applied::Got(d)) => Ok(full(&d)),
                Ok(_) => Err(ToolError::Failed(String::new())),
                Err(e) => Err(tool_error(e, Some(id), None)),
            }
        }
        "create_chart_object" => create(args, store, env, now_us, told),
        "update_chart_object" => update(args, store, env, now_us, told),
        "delete_chart_object" => delete(args, store, env, now_us, told),
        "chart_objects_batch" => batch(args, store, env, now_us, told),
        other => Err(ToolError::Unknown(other.to_string())),
    }
}

/// What a refused command tells the model.
fn tool_error(e: DrawingError, id: Option<u64>, symbol: Option<&str>) -> ToolError {
    let symbol = symbol.unwrap_or("这档商品");
    match e {
        DrawingError::NotFound => ToolError::Failed(format!("找不到这个图形（id {}）", id.unwrap_or_default())),
        DrawingError::Locked => ToolError::Failed("这个图形已锁定，玩家解锁前不能改".to_string()),
        DrawingError::LimitReached => ToolError::Failed(format!(
            "{symbol} 的图形已经有 {} 个了",
            super::drawings::MAX_PER_SYMBOL
        )),
        DrawingError::ChanLimitReached => ToolError::Failed(format!(
            "我在 {symbol} 画的图形已经有 {} 个了，先删掉一些",
            super::drawings::MAX_CHAN_PER_SYMBOL
        )),
        DrawingError::AccountLimitReached => {
            ToolError::Failed(format!("图形总数已达上限（{}）", super::drawings::MAX_PER_ACCOUNT))
        }
        DrawingError::BadSymbol => ToolError::BadArguments("symbol 要是六位数字代码".to_string()),
        DrawingError::BadPrice => ToolError::BadArguments("价格要是大于 0 的数字".to_string()),
        DrawingError::BadShape => ToolError::BadArguments("图形的种类不能改".to_string()),
        DrawingError::EmptyName => ToolError::BadArguments("名称不能是空的".to_string()),
        DrawingError::TooLong => ToolError::BadArguments(format!(
            "名称（{} 字）、说明（{} 字）或文字（{} 字）太长",
            super::drawings::NAME_MAX,
            super::drawings::DESCRIPTION_MAX,
            super::drawings::TEXT_MAX
        )),
        DrawingError::NameTaken => ToolError::BadArguments("名称重复，换一个名称".to_string()),
        DrawingError::Stale => ToolError::Failed(e.text().to_string()),
        DrawingError::NotLoggedIn => ToolError::Failed(e.text().to_string()),
        DrawingError::NothingToUndo => ToolError::Failed(e.text().to_string()),
    }
}

// ---------------------------------------------------------------------------------------------
// Reading the arguments
// ---------------------------------------------------------------------------------------------

fn bad(text: impl Into<String>) -> ToolError {
    ToolError::BadArguments(text.into())
}

/// A string argument (a number is taken as its text), trimmed; `None` when absent or blank.
fn text_arg(args: &Value, key: &str) -> Option<String> {
    let text = match args.get(key)? {
        Value::String(s) => s.trim().to_string(),
        Value::Number(n) => n.to_string(),
        _ => return None,
    };
    (!text.is_empty()).then_some(text)
}

fn id_arg(args: &Value) -> Result<u64, ToolError> {
    args.get("id")
        .and_then(Value::as_u64)
        .ok_or_else(|| bad("缺少 id（整数）"))
}

fn symbol_arg(args: &Value) -> Result<String, ToolError> {
    let s = text_arg(args, "symbol").ok_or_else(|| bad("缺少 symbol"))?;
    if s.len() == 6 && s.bytes().all(|b| b.is_ascii_digit()) {
        Ok(s)
    } else {
        Err(bad("symbol 要是六位数字代码"))
    }
}

fn price_of(text: &str) -> Result<Price, ToolError> {
    text.parse::<Price>().map_err(|_| bad(format!("价格「{text}」看不懂")))
}

fn price_arg(args: &Value, key: &str) -> Result<Option<Price>, ToolError> {
    text_arg(args, key).map(|t| price_of(&t)).transpose()
}

/// The newest trading day the chart shows; on a day without any shown, the last weekday up to today.
fn newest_day(env: &Env<'_>) -> u32 {
    if let Some(day) = env.axis.days().last() {
        return *day;
    }
    let mut day = env.today;
    while weekday_index(day).is_some_and(|w| w >= 5) {
        match day_date(day).and_then(|d| d.pred_opt()) {
            Some(prev) => day = day_number(prev),
            None => break,
        }
    }
    day
}

/// A time as the model writes it: `YYYY-MM-DD HH:MM`, or `HH:MM` on the newest trading day; it
/// settles on the end of the 5-minute bar it falls in.
fn time_of(text: &str, env: &Env<'_>) -> Result<i64, ToolError> {
    let text = text.trim();
    let wrong = || bad(format!("时间「{text}」看不懂，请写 2026-12-09 10:35 或 10:35"));
    let full = if text.contains('-') {
        text.to_string()
    } else {
        let day = newest_day(env);
        format!("{:04}-{:02}-{:02} {text}", day / 10_000, day / 100 % 100, day % 100)
    };
    let us = parse_time(&full).ok_or_else(wrong)?;
    let oldest = weekdays_back(newest_day(env), u32::from(MAX_CHART_DAYS)).unwrap_or(0);
    let date = kunlun_trading_app::model::chart::bar_day(us);
    if date != 0 && date < oldest {
        return Err(ToolError::Failed("这个时间比图表能加载的还早".to_string()));
    }
    Ok(us)
}

/// A point given as `{time, price}`; with `base`, what the object leaves out stays as it was.
fn anchor_arg(args: &Value, key: &str, env: &Env<'_>, base: Option<Anchor>) -> Result<Option<Anchor>, ToolError> {
    let Some(obj) = args.get(key) else {
        return Ok(None);
    };
    if !obj.is_object() {
        return Err(bad(format!("{key} 要写成 {{\"time\": …, \"price\": …}}")));
    }
    let time = match text_arg(obj, "time") {
        Some(t) => Some(time_of(&t, env)?),
        None => base.map(|b| b.time_us),
    };
    let price = match price_arg(obj, "price")? {
        Some(p) => Some(p),
        None => base.map(|b| b.price),
    };
    match (time, price) {
        (Some(time_us), Some(price)) => Ok(Some(Anchor { time_us, price })),
        _ => Err(bad(format!("{key} 需要 time 和 price"))),
    }
}

fn kind_of(name: &str) -> Option<ObjectKind> {
    Some(match name {
        "hline" => ObjectKind::HLine,
        "vline" => ObjectKind::VLine,
        "trend" => ObjectKind::Trend,
        "rect" => ObjectKind::Rect,
        "text" => ObjectKind::Text,
        "arrow" => ObjectKind::Arrow,
        _ => return None,
    })
}

fn kind_key(kind: ObjectKind) -> &'static str {
    match kind {
        ObjectKind::HLine => "hline",
        ObjectKind::VLine => "vline",
        ObjectKind::Trend => "trend",
        ObjectKind::Rect => "rect",
        ObjectKind::Text => "text",
        ObjectKind::Arrow => "arrow",
    }
}

fn dir_arg(args: &Value) -> Result<Option<ArrowDir>, ToolError> {
    match text_arg(args, "dir").as_deref() {
        None => Ok(None),
        Some("up") => Ok(Some(ArrowDir::Up)),
        Some("down") => Ok(Some(ArrowDir::Down)),
        Some("left") => Ok(Some(ArrowDir::Left)),
        Some("right") => Ok(Some(ArrowDir::Right)),
        Some(_) => Err(bad("dir 要是 up、down、left 或 right")),
    }
}

fn dir_key(dir: ArrowDir) -> &'static str {
    match dir {
        ArrowDir::Up => "up",
        ArrowDir::Down => "down",
        ArrowDir::Left => "left",
        ArrowDir::Right => "right",
    }
}

fn bool_arg(args: &Value, key: &str) -> Result<Option<bool>, ToolError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(_) => Err(bad(format!("{key} 要是 true 或 false"))),
    }
}

fn int_arg(args: &Value, key: &str, range: std::ops::RangeInclusive<u8>) -> Result<Option<u8>, ToolError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_u64()
            .and_then(|n| u8::try_from(n).ok())
            .filter(|n| range.contains(n))
            .map(Some)
            .ok_or_else(|| bad(format!("{key} 要是 {} 到 {} 的整数", range.start(), range.end()))),
    }
}

fn color_arg(args: &Value) -> Result<Option<[u8; 3]>, ToolError> {
    let Some(text) = text_arg(args, "color") else {
        return Ok(None);
    };
    let hex = text.strip_prefix('#').unwrap_or(&text);
    if hex.len() != 6 || !hex.is_ascii() {
        return Err(bad(format!("颜色「{text}」要写成 #RRGGBB")));
    }
    let byte =
        |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).map_err(|_| bad(format!("颜色「{text}」要写成 #RRGGBB")));
    Ok(Some([byte(0)?, byte(2)?, byte(4)?]))
}

fn line_arg(args: &Value) -> Result<Option<LineStyle>, ToolError> {
    match text_arg(args, "line").as_deref() {
        None => Ok(None),
        Some("solid") => Ok(Some(LineStyle::Solid)),
        Some("dashed") => Ok(Some(LineStyle::Dashed)),
        Some("dotted") => Ok(Some(LineStyle::Dotted)),
        Some(_) => Err(bad("line 要是 solid、dashed 或 dotted")),
    }
}

fn alpha_of(percent: u8) -> u8 {
    u8::try_from((u32::from(percent.min(100)) * 255 + 50) / 100).unwrap_or(255)
}

fn percent_of(alpha: u8) -> u8 {
    u8::try_from((u32::from(alpha) * 100 + 127) / 255).unwrap_or(100)
}

/// The look the arguments ask for on top of `style`: colour, width, line, fill and its opacity.
fn restyle(mut style: ObjectStyle, args: &Value) -> Result<ObjectStyle, ToolError> {
    if let Some([r, g, b]) = color_arg(args)? {
        style.rgba = [r, g, b, 255];
    }
    if let Some(w) = int_arg(args, "width", 1..=MAX_WIDTH)? {
        style.width = w;
    }
    if let Some(line) = line_arg(args)? {
        style.line = line;
    }
    if let Some(on) = bool_arg(args, "fill")? {
        style.fill = on;
    }
    if let Some(p) = int_arg(args, "opacity", 0..=100)? {
        style.fill_alpha = alpha_of(p);
    }
    Ok(style)
}

// ---------------------------------------------------------------------------------------------
// The tools
// ---------------------------------------------------------------------------------------------

fn list(args: &Value, store: &mut DrawingStore, now_us: u64) -> Result<Value, ToolError> {
    let symbol = match text_arg(args, "symbol") {
        Some(_) => Some(symbol_arg(args)?),
        None => None,
    };
    let origin = match text_arg(args, "origin").as_deref() {
        None | Some("all") => None,
        Some("player") => Some(Origin::Player),
        Some("chan") => Some(Origin::Chan),
        Some(_) => return Err(bad("origin 要是 player、chan 或 all")),
    };
    let kind = match text_arg(args, "kind") {
        None => None,
        Some(k) => Some(kind_of(&k).ok_or_else(|| bad(KIND_HINT))?),
    };
    match store.apply(DrawingCommand::List { symbol, origin, kind }, Actor::Chan, now_us) {
        Ok(Applied::Listed(found)) => Ok(Value::Array(found.iter().take(LIST_MAX).map(summary).collect())),
        Ok(_) => Err(ToolError::Failed(String::new())),
        Err(e) => Err(tool_error(e, None, None)),
    }
}

/// Where each time of `shape` falls on the chart, told when it does not fall on a bar.
fn snap_notes(shape: &Geometry, env: &Env<'_>) -> Vec<String> {
    if env.axis.days().is_empty() {
        return Vec::new();
    }
    let mut notes: Vec<String> = Vec::new();
    for us in shape.times() {
        let when = format_time(us);
        let clock = when.get(11..).unwrap_or(&when);
        let note = match env.axis.position_at(us) {
            Placement::At(_) => continue,
            Placement::Before => format!("{when} 比图表现在加载的历史还早，图上要把天数调大才看得到"),
            Placement::Snapped { why, .. } => match why {
                SnapReason::LunchBreak => format!("{clock} 在午休，已对齐到 11:30"),
                SnapReason::BeforeOpen => format!("{clock} 在开盘前，已对齐到 09:35"),
                SnapReason::AfterClose => format!("{clock} 在收盘后，已对齐到 15:00"),
                SnapReason::NotATradingDay => format!("{when} 不是交易日，画在两个交易日之间"),
                SnapReason::Future => format!("{when} 在未来，按平日推算"),
            },
        };
        if !notes.contains(&note) {
            notes.push(note);
        }
    }
    notes
}

fn create(
    args: &Value,
    store: &mut DrawingStore,
    env: &Env<'_>,
    now_us: u64,
    told: &mut Vec<Told>,
) -> Result<Value, ToolError> {
    let symbol = symbol_arg(args)?;
    if !(env.known)(&symbol) {
        return Err(ToolError::Failed("没有这个代码".to_string()));
    }
    let kind_text = text_arg(args, "kind").ok_or_else(|| bad("缺少 kind"))?;
    let kind = kind_of(&kind_text).ok_or_else(|| bad(KIND_HINT))?;
    let missing = |what: &str| bad(format!("{} 需要 {what}", kind_key(kind)));
    let anchor =
        |key: &str| -> Result<Anchor, ToolError> { anchor_arg(args, key, env, None)?.ok_or_else(|| missing(key)) };
    let filled = bool_arg(args, "fill")?.unwrap_or(false);
    let shape = match kind {
        ObjectKind::HLine => Geometry::HLine {
            price: price_arg(args, "price")?.ok_or_else(|| missing("price"))?,
        },
        ObjectKind::VLine => Geometry::VLine {
            time_us: time_of(&text_arg(args, "time").ok_or_else(|| missing("time"))?, env)?,
        },
        ObjectKind::Trend => Geometry::Trend {
            a: anchor("from")?,
            b: anchor("to")?,
            ray_left: bool_arg(args, "ray_left")?.unwrap_or(false),
            ray_right: bool_arg(args, "ray_right")?.unwrap_or(false),
        },
        ObjectKind::Rect => Geometry::Rect {
            a: anchor("from")?,
            b: anchor("to")?,
        },
        ObjectKind::Text => Geometry::Text {
            at: anchor("at")?,
            text: text_arg(args, "text").ok_or_else(|| missing("text"))?,
            size: kunlun_trading_app::model::chart_objects::DEFAULT_TEXT_SIZE,
            align: TextAlign::default(),
            boxed: false,
        },
        ObjectKind::Arrow => Geometry::Arrow {
            at: anchor("at")?,
            dir: dir_arg(args)?.unwrap_or_default(),
        },
    };
    let tool = match &shape {
        Geometry::HLine { .. } => DrawTool::HLine,
        Geometry::VLine { .. } => DrawTool::VLine,
        Geometry::Trend { .. } => DrawTool::Trend,
        Geometry::Rect { .. } if filled => DrawTool::FilledRect,
        Geometry::Rect { .. } => DrawTool::Rect,
        Geometry::Text { .. } => DrawTool::Text,
        Geometry::Arrow { dir, .. } => DrawTool::Arrow(*dir),
    };
    let mut base = default_style(tool);
    base.rgba = [PLAN_RGB[0], PLAN_RGB[1], PLAN_RGB[2], 255];
    if kind == ObjectKind::Rect {
        base.fill_alpha = alpha_of(FILL_PERCENT);
    }
    let style = restyle(base, args)?;
    let description = text_arg(args, "description");
    let cmd = DrawingCommand::Create {
        symbol: symbol.clone(),
        shape: shape.clone(),
        style: Some(style),
        show_price: None,
        name: text_arg(args, "name"),
        description: description.clone(),
    };
    match store.apply(cmd, Actor::Chan, now_us) {
        Ok(Applied::Created { id, name, mut notes }) => {
            // A description she wrote is for the player to read on the chart.
            if description.is_some() {
                let patch = DrawingPatch {
                    show_description: Some(true),
                    ..DrawingPatch::default()
                };
                let _ = store.apply(
                    DrawingCommand::Update {
                        id,
                        patch,
                        base_updated_us: None,
                    },
                    Actor::Chan,
                    now_us,
                );
            }
            let made = store.get(id).map_or(shape, |d| d.shape.clone());
            notes.extend(snap_notes(&made, env));
            let stock = (env.stock_name)(&symbol).unwrap_or_else(|| symbol.clone());
            let label = match &description {
                Some(d) => format!("{name}「{d}」"),
                None => name.clone(),
            };
            told.push(Told {
                symbol,
                text: fill(ZH.drawing_msg_made, &[&stock, &label]),
            });
            Ok(json!({"ok": true, "id": id, "name": name, "notes": notes}))
        }
        Ok(_) => Err(ToolError::Failed(String::new())),
        Err(e) => Err(tool_error(e, None, Some(&symbol))),
    }
}

/// The points and words the arguments change on `old`, as the shape that results.
fn reshape(old: &Geometry, args: &Value, env: &Env<'_>) -> Result<Option<Geometry>, ToolError> {
    let has = |key: &str| args.get(key).is_some_and(|v| !v.is_null());
    let kind = kind_key(old.kind());
    let foreign = |keys: &[&str]| -> Result<(), ToolError> {
        match keys.iter().find(|k| has(k)) {
            Some(k) => Err(bad(format!("{kind} 没有 {k}"))),
            None => Ok(()),
        }
    };
    let shape = match old {
        Geometry::HLine { price } => {
            foreign(&["time", "from", "to", "at", "text", "dir", "ray_left", "ray_right"])?;
            Geometry::HLine {
                price: price_arg(args, "price")?.unwrap_or(*price),
            }
        }
        Geometry::VLine { time_us } => {
            foreign(&["price", "from", "to", "at", "text", "dir", "ray_left", "ray_right"])?;
            Geometry::VLine {
                time_us: match text_arg(args, "time") {
                    Some(t) => time_of(&t, env)?,
                    None => *time_us,
                },
            }
        }
        Geometry::Trend {
            a,
            b,
            ray_left,
            ray_right,
        } => {
            foreign(&["price", "time", "at", "text", "dir"])?;
            Geometry::Trend {
                a: anchor_arg(args, "from", env, Some(*a))?.unwrap_or(*a),
                b: anchor_arg(args, "to", env, Some(*b))?.unwrap_or(*b),
                ray_left: bool_arg(args, "ray_left")?.unwrap_or(*ray_left),
                ray_right: bool_arg(args, "ray_right")?.unwrap_or(*ray_right),
            }
        }
        Geometry::Rect { a, b } => {
            foreign(&["price", "time", "at", "text", "dir", "ray_left", "ray_right"])?;
            Geometry::Rect {
                a: anchor_arg(args, "from", env, Some(*a))?.unwrap_or(*a),
                b: anchor_arg(args, "to", env, Some(*b))?.unwrap_or(*b),
            }
        }
        Geometry::Text {
            at,
            text,
            size,
            align,
            boxed,
        } => {
            foreign(&["price", "time", "from", "to", "dir", "ray_left", "ray_right"])?;
            Geometry::Text {
                at: anchor_arg(args, "at", env, Some(*at))?.unwrap_or(*at),
                text: text_arg(args, "text").unwrap_or_else(|| text.clone()),
                size: *size,
                align: *align,
                boxed: *boxed,
            }
        }
        Geometry::Arrow { at, dir } => {
            foreign(&["price", "time", "from", "to", "text", "ray_left", "ray_right"])?;
            Geometry::Arrow {
                at: anchor_arg(args, "at", env, Some(*at))?.unwrap_or(*at),
                dir: dir_arg(args)?.unwrap_or(*dir),
            }
        }
    };
    Ok((&shape != old).then_some(shape))
}

/// The price of a horizontal line, as the sentences quote it.
fn hline_price(d: &Drawing) -> Option<Price> {
    match d.shape {
        Geometry::HLine { price } => Some(price),
        _ => None,
    }
}

fn update(
    args: &Value,
    store: &mut DrawingStore,
    env: &Env<'_>,
    now_us: u64,
    told: &mut Vec<Told>,
) -> Result<Value, ToolError> {
    let id = id_arg(args)?;
    let old = store
        .get(id)
        .cloned()
        .ok_or_else(|| tool_error(DrawingError::NotFound, Some(id), None))?;
    let style = restyle(old.style, args)?;
    let patch = DrawingPatch {
        name: text_arg(args, "name"),
        description: args
            .get("description")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_string()),
        shape: reshape(&old.shape, args, env)?,
        style: (style != old.style).then_some(style),
        hidden: bool_arg(args, "hidden")?,
        ..DrawingPatch::default()
    };
    let cmd = DrawingCommand::Update {
        id,
        patch,
        base_updated_us: None,
    };
    match store.apply(cmd, Actor::Chan, now_us) {
        Ok(Applied::Updated { mut notes }) => {
            if let Some(new) = store.get(id) {
                notes.extend(snap_notes(&new.shape, env));
                if *new != old {
                    told.push(Told {
                        symbol: new.symbol.clone(),
                        text: change_sentence(&old, new),
                    });
                }
            }
            Ok(json!({"ok": true, "notes": notes}))
        }
        Ok(_) => Err(ToolError::Failed(String::new())),
        Err(e) => Err(tool_error(e, Some(id), Some(&old.symbol))),
    }
}

/// What she tells the player of a change of hers.
fn change_sentence(old: &Drawing, new: &Drawing) -> String {
    let moved = hline_price(old).zip(hline_price(new)).filter(|(a, b)| a != b);
    match (old.origin, moved) {
        (Origin::Chan, Some((_, to))) => fill(ZH.drawing_msg_moved, &[&new.name, &to.to_string()]),
        (Origin::Chan, None) => fill(ZH.drawing_msg_changed, &[&new.name]),
        (Origin::Player, Some((from, to))) => fill(
            ZH.drawing_msg_changed_yours_price,
            &[&new.name, &from.to_string(), &to.to_string()],
        ),
        (Origin::Player, None) => fill(ZH.drawing_msg_changed_yours, &[&new.name]),
    }
}

fn delete(
    args: &Value,
    store: &mut DrawingStore,
    _env: &Env<'_>,
    now_us: u64,
    told: &mut Vec<Told>,
) -> Result<Value, ToolError> {
    let id = id_arg(args)?;
    let old = store
        .get(id)
        .cloned()
        .ok_or_else(|| tool_error(DrawingError::NotFound, Some(id), None))?;
    match store.apply(DrawingCommand::Delete { id }, Actor::Chan, now_us) {
        Ok(_) => {
            let template = match old.origin {
                Origin::Chan => ZH.drawing_msg_deleted,
                Origin::Player => ZH.drawing_msg_deleted_yours,
            };
            told.push(Told {
                symbol: old.symbol.clone(),
                text: fill(template, &[&old.name]),
            });
            Ok(json!({"ok": true}))
        }
        Err(e) => Err(tool_error(e, Some(id), Some(&old.symbol))),
    }
}

fn batch(
    args: &Value,
    store: &mut DrawingStore,
    env: &Env<'_>,
    now_us: u64,
    told: &mut Vec<Told>,
) -> Result<Value, ToolError> {
    let ops = args
        .get("ops")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
        .ok_or_else(|| bad("缺少 ops（一个数组）"))?;
    if ops.len() > BATCH_MAX {
        return Err(bad(format!("ops 最多 {BATCH_MAX} 个")));
    }
    let mut results = Vec::new();
    for op in ops {
        let name = op.get("op").and_then(Value::as_str).unwrap_or_default();
        let empty = Value::Object(Map::new());
        let inner = op.get("args").unwrap_or(&empty);
        let tool = match name {
            "create" => "create_chart_object",
            "update" => "update_chart_object",
            "delete" => "delete_chart_object",
            _ => {
                results.push(json!({"op": name, "ok": false, "error": "op 要是 create、update 或 delete"}));
                continue;
            }
        };
        match exec(tool, inner, store, env, now_us, told) {
            Ok(mut done) => {
                if let Some(o) = done.as_object_mut() {
                    o.insert("op".to_string(), json!(name));
                }
                results.push(done);
            }
            Err(e) => results.push(json!({"op": name, "ok": false, "error": e.to_string()})),
        }
    }
    Ok(json!({"results": results}))
}

// ---------------------------------------------------------------------------------------------
// What the model reads of a drawing
// ---------------------------------------------------------------------------------------------

fn point(a: &Anchor) -> Value {
    json!({"time": format_time(a.time_us), "price": a.price.to_string()})
}

/// The geometry fields of `d`, by its kind.
fn shape_fields(d: &Drawing, out: &mut Map<String, Value>) {
    match &d.shape {
        Geometry::HLine { price } => {
            out.insert("price".into(), json!(price.to_string()));
        }
        Geometry::VLine { time_us } => {
            out.insert("time".into(), json!(format_time(*time_us)));
        }
        Geometry::Trend {
            a,
            b,
            ray_left,
            ray_right,
        } => {
            out.insert("from".into(), point(a));
            out.insert("to".into(), point(b));
            out.insert("ray_left".into(), json!(ray_left));
            out.insert("ray_right".into(), json!(ray_right));
        }
        Geometry::Rect { a, b } => {
            out.insert("from".into(), point(a));
            out.insert("to".into(), point(b));
            out.insert("fill".into(), json!(d.style.fill));
        }
        Geometry::Text { at, text, .. } => {
            out.insert("at".into(), point(at));
            out.insert("text".into(), json!(text));
        }
        Geometry::Arrow { at, dir } => {
            out.insert("at".into(), point(at));
            out.insert("dir".into(), json!(dir_key(*dir)));
        }
    }
}

fn origin_key(o: Origin) -> &'static str {
    match o {
        Origin::Player => "player",
        Origin::Chan => "chan",
    }
}

/// One line of a listing.
fn summary(d: &Drawing) -> Value {
    let mut out = Map::new();
    out.insert("id".into(), json!(d.id));
    out.insert("symbol".into(), json!(d.symbol));
    out.insert("name".into(), json!(d.name));
    out.insert("kind".into(), json!(kind_key(d.shape.kind())));
    out.insert("origin".into(), json!(origin_key(d.origin)));
    shape_fields(d, &mut out);
    out.insert("description".into(), json!(d.description));
    out.insert("locked".into(), json!(d.locked));
    out.insert("hidden".into(), json!(d.hidden));
    out.insert(
        "updated".into(),
        json!(format_time(i64::try_from(d.updated_us).unwrap_or(i64::MAX))),
    );
    Value::Object(out)
}

fn align_key(a: TextAlign) -> &'static str {
    match a {
        TextAlign::TopLeft => "top_left",
        TextAlign::Top => "top",
        TextAlign::TopRight => "top_right",
        TextAlign::Left => "left",
        TextAlign::Center => "center",
        TextAlign::Right => "right",
        TextAlign::BottomLeft => "bottom_left",
        TextAlign::Bottom => "bottom",
        TextAlign::BottomRight => "bottom_right",
    }
}

/// Every property of a drawing.
fn full(d: &Drawing) -> Value {
    let mut out = match summary(d) {
        Value::Object(o) => o,
        _ => Map::new(),
    };
    let [r, g, b, _] = d.style.rgba;
    out.insert("color".into(), json!(format!("#{r:02X}{g:02X}{b:02X}")));
    out.insert("width".into(), json!(d.style.width));
    out.insert(
        "line".into(),
        json!(match d.style.line {
            LineStyle::Solid => "solid",
            LineStyle::Dashed => "dashed",
            LineStyle::Dotted => "dotted",
        }),
    );
    out.insert("opacity".into(), json!(percent_of(d.style.fill_alpha)));
    out.insert("background".into(), json!(d.style.background));
    out.insert("show_price".into(), json!(d.show_price));
    out.insert("show_description".into(), json!(d.show_description));
    if let Geometry::Text { size, align, boxed, .. } = &d.shape {
        out.insert("size".into(), json!(size));
        out.insert("align".into(), json!(align_key(*align)));
        out.insert("boxed".into(), json!(boxed));
    }
    out.insert(
        "created".into(),
        json!(format_time(i64::try_from(d.created_us).unwrap_or(i64::MAX))),
    );
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kunlun_client::{market_local_to_utc, Market};

    /// A Wednesday, so the day before it is also a trading day.
    const DAY: u32 = 20_261_209;

    fn env<'a>(days: &[u32], names: &'a dyn Fn(&str) -> Option<String>, known: &'a dyn Fn(&str) -> bool) -> Env<'a> {
        Env {
            axis: DaysAxis::new(days.to_vec()),
            today: DAY,
            stock_name: names,
            known,
        }
    }

    fn name_of(s: &str) -> Option<String> {
        (s == "600519").then(|| "贵州茅台".to_string())
    }

    fn open_store() -> DrawingStore {
        let mut s = DrawingStore::default();
        s.reset(true);
        s
    }

    fn us(day: u32, h: u32, m: u32) -> i64 {
        let date = day_date(day).unwrap();
        market_local_to_utc(Market::CnA, date.and_hms_opt(h, m, 0).unwrap()).unwrap()
    }

    fn call(store: &mut DrawingStore, tool: &str, args: Value) -> Outcome {
        run(
            tool,
            &args,
            store,
            &env(&[20_261_208, DAY], &name_of, &|_| true),
            5_000_000,
        )
    }

    #[test]
    fn a_bare_clock_time_is_on_the_newest_day_the_chart_shows_and_a_weekend_means_the_last_weekday() {
        let names = &name_of;
        let known = &|_: &str| true;
        let shown = env(&[20_261_204, 20_261_207], names, known);
        assert_eq!(time_of("10:35", &shown).unwrap(), us(20_261_207, 10, 35));
        assert_eq!(
            time_of("2026-12-04 10:31", &shown).unwrap(),
            us(20_261_204, 10, 35),
            "settles on the bar end"
        );
        // The chart shows nothing and today is a Saturday: the Friday before.
        let mut saturday = env(&[], names, known);
        saturday.today = 20_261_212;
        assert_eq!(time_of("10:35", &saturday).unwrap(), us(20_261_211, 10, 35));
        assert!(
            matches!(time_of("明天", &shown), Err(ToolError::BadArguments(m)) if m.contains("明天") && m.contains("10:35"))
        );
        // Older than the chart can ever load.
        assert_eq!(
            time_of("2020-01-02 10:00", &shown),
            Err(ToolError::Failed("这个时间比图表能加载的还早".to_string()))
        );
    }

    #[test]
    fn she_creates_each_kind_in_her_colour_and_the_player_is_told() {
        let mut store = open_store();
        let made = call(
            &mut store,
            "create_chart_object",
            json!({"symbol": "600519", "kind": "rect", "from": {"time": "09:45", "price": "1490"},
                   "to": {"time": "12:05", "price": "1470.004"}, "fill": true, "description": "早盘震荡区"}),
        );
        let v = made.result.unwrap();
        assert_eq!((v["ok"].clone(), v["name"].clone()), (json!(true), json!("矩形 1")));
        let notes: Vec<&str> = v["notes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n.as_str().unwrap())
            .collect();
        assert!(notes.contains(&"价格已对齐到 0.01"), "{notes:?}");
        assert!(notes.contains(&"12:05 在午休，已对齐到 11:30"), "{notes:?}");
        assert_eq!(made.told.len(), 1);
        assert_eq!(made.told[0].symbol, "600519");
        assert_eq!(made.told[0].text, "在 贵州茅台 画了 矩形 1「早盘震荡区」");
        let d = &store.drawings()[0];
        assert_eq!(d.origin, Origin::Chan);
        assert_eq!(d.style.rgba, [PLAN_RGB[0], PLAN_RGB[1], PLAN_RGB[2], 255]);
        assert!(d.style.fill && d.style.background);
        assert_eq!(d.style.fill_alpha, alpha_of(20));
        assert!(d.show_description, "what she wrote about it is shown on the chart");
        assert_eq!(
            d.shape,
            Geometry::Rect {
                a: Anchor {
                    time_us: us(20_261_209, 9, 45),
                    price: "1490.00".parse().unwrap()
                },
                b: Anchor {
                    time_us: us(20_261_209, 12, 5),
                    price: "1470.00".parse().unwrap()
                },
            }
        );
        for args in [
            json!({"symbol": "600519", "kind": "hline", "price": "1500", "color": "#FF8800", "width": 3, "line": "dashed"}),
            json!({"symbol": "600519", "kind": "vline", "time": "2026-12-08 14:30"}),
            json!({"symbol": "600519", "kind": "trend", "from": {"time": "09:35", "price": "1480"},
                   "to": {"time": "10:35", "price": "1495"}, "ray_right": true}),
            json!({"symbol": "600519", "kind": "text", "at": {"time": "10:00", "price": "1500"}, "text": "放量突破？"}),
        ] {
            assert_eq!(
                call(&mut store, "create_chart_object", args).result.unwrap()["ok"],
                true
            );
        }
        let h = store.drawings().iter().find(|d| d.name == "水平线 1").unwrap();
        assert_eq!(
            (h.style.rgba, h.style.width, h.style.line),
            ([255, 136, 0, 255], 3, LineStyle::Dashed)
        );
        assert!(store.drawings().iter().all(|d| d.origin == Origin::Chan));
        assert_eq!(store.drawings().len(), 5);
    }

    #[test]
    fn she_draws_an_arrow_turns_it_and_reads_its_way() {
        let mut store = open_store();
        // The player's pen is not hers.
        store.set_pen(Some([1, 2, 3]));
        let at = json!({"time": "10:00", "price": "1500"});
        let made = call(
            &mut store,
            "create_chart_object",
            json!({"symbol": "600519", "kind": "arrow", "at": at, "dir": "down", "description": "量缩"}),
        );
        assert_eq!(made.result.unwrap()["name"], "箭头 1");
        assert_eq!(made.told[0].text, "在 贵州茅台 画了 箭头 1「量缩」");
        let d = store.drawings()[0].clone();
        assert_eq!(d.style.rgba, [PLAN_RGB[0], PLAN_RGB[1], PLAN_RGB[2], 255]);
        assert!(matches!(
            d.shape,
            Geometry::Arrow {
                dir: ArrowDir::Down,
                ..
            }
        ));
        let turned = call(&mut store, "update_chart_object", json!({"id": d.id, "dir": "left"}));
        assert!(turned.result.is_ok());
        let read = call(&mut store, "get_chart_object", json!({"id": d.id}))
            .result
            .unwrap();
        assert_eq!(
            (read["kind"].clone(), read["dir"].clone(), read["at"]["price"].clone()),
            (json!("arrow"), json!("left"), json!("1500.00"))
        );
        // Without a way it points up; another kind has none, and a wrong word is told.
        let up = call(
            &mut store,
            "create_chart_object",
            json!({"symbol": "600519", "kind": "arrow", "at": at}),
        );
        assert!(up.result.is_ok());
        assert!(matches!(
            store.drawings()[1].shape,
            Geometry::Arrow { dir: ArrowDir::Up, .. }
        ));
        let err =
            |store: &mut DrawingStore, tool: &str, args: Value| call(store, tool, args).result.unwrap_err().to_string();
        assert!(err(&mut store, "update_chart_object", json!({"id": d.id, "dir": "north"})).contains("up、down"));
        assert_eq!(
            err(&mut store, "update_chart_object", json!({"id": d.id, "text": "x"})),
            "参数不对：arrow 没有 text"
        );
        assert_eq!(
            err(
                &mut store,
                "create_chart_object",
                json!({"symbol": "600519", "kind": "arrow"})
            ),
            "参数不对：arrow 需要 at"
        );
    }

    #[test]
    fn a_call_that_does_not_fit_says_what_is_wrong() {
        let mut store = open_store();
        let err = |store: &mut DrawingStore, args: Value| {
            call(store, "create_chart_object", args).result.unwrap_err().to_string()
        };
        assert_eq!(
            err(&mut store, json!({"symbol": "600519", "kind": "hline"})),
            "参数不对：hline 需要 price"
        );
        assert_eq!(
            err(&mut store, json!({"symbol": "600519", "kind": "hline", "price": "abc"})),
            "参数不对：价格「abc」看不懂"
        );
        assert!(
            err(&mut store, json!({"symbol": "600519", "kind": "vline", "time": "明天"}))
                .contains("时间「明天」看不懂")
        );
        assert!(err(&mut store, json!({"symbol": "6005", "kind": "hline", "price": "1"})).contains("六位数字"));
        assert!(err(&mut store, json!({"symbol": "600519", "kind": "circle"})).contains("kind"));
        assert!(err(&mut store, json!({"symbol": "600519", "kind": "hline", "price": "-3"})).contains("大于 0"));
        assert!(err(
            &mut store,
            json!({"symbol": "600519", "kind": "hline", "price": "1", "color": "red"})
        )
        .contains("#RRGGBB"));
        assert!(store.drawings().is_empty(), "nothing was made by the failed calls");
        // An unknown symbol.
        let r = run(
            "create_chart_object",
            &json!({"symbol": "999999", "kind": "hline", "price": "1"}),
            &mut store,
            &env(&[DAY], &name_of, &|s| s == "600519"),
            1,
        );
        assert_eq!(r.result.unwrap_err().to_string(), "没有这个代码");
        // Nothing logged in.
        let mut closed = DrawingStore::default();
        let r = call(&mut closed, "list_chart_objects", json!({}));
        assert_eq!(r.result.unwrap_err().to_string(), "还没有登录账户");
    }

    #[test]
    fn she_lists_gets_updates_and_deletes_and_what_is_the_players_is_marked() {
        let mut store = open_store();
        let player = store
            .apply(
                DrawingCommand::Create {
                    symbol: "600519".into(),
                    shape: Geometry::HLine {
                        price: "1505.00".parse().unwrap(),
                    },
                    style: None,
                    show_price: None,
                    name: None,
                    description: Some("前高".into()),
                },
                Actor::Player,
                1,
            )
            .unwrap();
        let Applied::Created { id: theirs, .. } = player else {
            panic!()
        };
        let hers = call(
            &mut store,
            "create_chart_object",
            json!({"symbol": "600519", "kind": "hline", "price": "1450"}),
        )
        .result
        .unwrap()["id"]
            .as_u64()
            .unwrap();
        // Listing: the newest first, with the origin.
        let all = call(&mut store, "list_chart_objects", json!({})).result.unwrap();
        let all = all.as_array().unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(
            (all[0]["origin"].clone(), all[0]["id"].clone()),
            (json!("chan"), json!(hers))
        );
        assert_eq!(
            (
                all[1]["origin"].clone(),
                all[1]["price"].clone(),
                all[1]["description"].clone()
            ),
            (json!("player"), json!("1505.00"), json!("前高"))
        );
        let mut only = |origin: &str| {
            call(
                &mut store,
                "list_chart_objects",
                json!({"origin": origin, "kind": "hline", "symbol": "600519"}),
            )
            .result
            .unwrap()
            .as_array()
            .unwrap()
            .len()
        };
        assert_eq!((only("player"), only("chan"), only("all")), (1, 1, 2));
        // Getting one gives every property.
        let one = call(&mut store, "get_chart_object", json!({"id": theirs}))
            .result
            .unwrap();
        assert_eq!(
            (one["kind"].clone(), one["show_price"].clone(), one["width"].clone()),
            (json!("hline"), json!(true), json!(1))
        );
        assert!(one["color"].as_str().unwrap().starts_with('#'));
        assert_eq!(
            call(&mut store, "get_chart_object", json!({"id": 999}))
                .result
                .unwrap_err()
                .to_string(),
            "找不到这个图形（id 999）"
        );
        // Her own line moves; the player's is changed too, with the old and the new price told.
        let moved = call(&mut store, "update_chart_object", json!({"id": hers, "price": "1488"}));
        assert_eq!(moved.result.unwrap()["ok"], true);
        assert_eq!(moved.told[0].text, "把 水平线 2 移到 1488.00");
        let changed = call(
            &mut store,
            "update_chart_object",
            json!({"id": theirs, "price": "1508"}),
        );
        assert_eq!(changed.told[0].text, "改了你的 水平线 1：1505.00 → 1508.00");
        // An update that changes nothing tells nothing.
        let same = call(
            &mut store,
            "update_chart_object",
            json!({"id": theirs, "price": "1508"}),
        );
        assert!(same.result.is_ok() && same.told.is_empty());
        // A field the kind does not have.
        let err = call(
            &mut store,
            "update_chart_object",
            json!({"id": hers, "from": {"price": "1"}}),
        )
        .result
        .unwrap_err();
        assert_eq!(err.to_string(), "参数不对：hline 没有 from");
        // Deleting: hers quietly, the player's with the way back told.
        let gone = call(&mut store, "delete_chart_object", json!({"id": hers}));
        assert_eq!(gone.told[0].text, "删掉了 水平线 2");
        let gone = call(&mut store, "delete_chart_object", json!({"id": theirs}));
        assert_eq!(gone.told[0].text, "删掉了你的 水平线 1（可以在图形清单点「复原」）");
        assert!(store.drawings().is_empty());
        assert_eq!(store.trash().len(), 2, "both can be brought back");
        assert_eq!(store.trash()[1].by, Origin::Chan);
    }

    #[test]
    fn a_locked_drawing_is_refused_and_she_can_neither_lock_nor_unlock() {
        let mut store = open_store();
        let Applied::Created { id, .. } = store
            .apply(
                DrawingCommand::Create {
                    symbol: "600519".into(),
                    shape: Geometry::HLine {
                        price: "1505.00".parse().unwrap(),
                    },
                    style: None,
                    show_price: None,
                    name: None,
                    description: None,
                },
                Actor::Player,
                1,
            )
            .unwrap()
        else {
            panic!()
        };
        store
            .apply(
                DrawingCommand::Update {
                    id,
                    patch: DrawingPatch {
                        locked: Some(true),
                        ..DrawingPatch::default()
                    },
                    base_updated_us: None,
                },
                Actor::Player,
                2,
            )
            .unwrap();
        let locked = "这个图形已锁定，玩家解锁前不能改";
        for (tool, args) in [
            ("update_chart_object", json!({"id": id, "price": "1"})),
            ("update_chart_object", json!({"id": id, "hidden": true})),
            ("update_chart_object", json!({"id": id, "locked": false})),
            ("delete_chart_object", json!({"id": id})),
        ] {
            let r = call(&mut store, tool, args);
            assert_eq!(r.result.unwrap_err().to_string(), locked);
            assert!(r.told.is_empty());
        }
        let d = store.get(id).unwrap();
        assert!(d.locked && !d.hidden);
        assert_eq!(
            d.shape,
            Geometry::HLine {
                price: "1505.00".parse().unwrap()
            }
        );
        // She can still read it.
        assert_eq!(
            call(&mut store, "get_chart_object", json!({"id": id})).result.unwrap()["locked"],
            true
        );
    }

    #[test]
    fn a_batch_runs_in_order_reports_each_and_goes_on_after_a_failure() {
        let mut store = open_store();
        let r = call(
            &mut store,
            "chart_objects_batch",
            json!({"ops": [
                {"op": "create", "args": {"symbol": "600519", "kind": "hline", "price": "1500"}},
                {"op": "create", "args": {"symbol": "600519", "kind": "hline"}},
                {"op": "update", "args": {"id": 1, "price": "1501"}},
                {"op": "paint", "args": {}},
                {"op": "delete", "args": {"id": 77}},
                {"op": "delete", "args": {"id": 1}},
            ]}),
        );
        let results = r.result.unwrap()["results"].clone();
        let results = results.as_array().unwrap();
        assert_eq!(results.len(), 6);
        assert_eq!(
            (
                results[0]["ok"].clone(),
                results[0]["op"].clone(),
                results[0]["id"].clone()
            ),
            (json!(true), json!("create"), json!(1))
        );
        assert_eq!(results[1]["ok"], false);
        assert_eq!(results[1]["error"], "参数不对：hline 需要 price");
        assert_eq!(results[2]["ok"], true);
        assert!(results[3]["error"].as_str().unwrap().contains("create"));
        assert_eq!(results[4]["error"], "找不到这个图形（id 77）");
        assert_eq!(results[5]["ok"], true);
        assert_eq!(r.told.len(), 3, "one sentence for each change that was made");
        // Too many, none, and the wrong shape of it.
        let many: Vec<Value> = (0..21).map(|_| json!({"op": "delete", "args": {"id": 1}})).collect();
        assert!(call(&mut store, "chart_objects_batch", json!({"ops": many}))
            .result
            .unwrap_err()
            .to_string()
            .contains("20"));
        assert!(call(&mut store, "chart_objects_batch", json!({"ops": []}))
            .result
            .is_err());
        assert!(call(&mut store, "chart_objects_batch", json!({})).result.is_err());
    }

    #[test]
    fn the_limits_of_the_store_reach_the_model_in_words() {
        let mut store = open_store();
        for i in 0..super::super::drawings::MAX_CHAN_PER_SYMBOL {
            let r = call(
                &mut store,
                "create_chart_object",
                json!({"symbol": "600519", "kind": "hline", "price": format!("{}", 100 + i)}),
            );
            assert!(r.result.is_ok());
        }
        let r = call(
            &mut store,
            "create_chart_object",
            json!({"symbol": "600519", "kind": "hline", "price": "999"}),
        );
        assert_eq!(
            r.result.unwrap_err().to_string(),
            "我在 600519 画的图形已经有 50 个了，先删掉一些"
        );
        let r = call(
            &mut store,
            "create_chart_object",
            json!({"symbol": "600519", "kind": "hline", "price": "998", "name": "水平线 1"}),
        );
        assert!(r.result.is_err());
        assert_eq!(
            call(&mut store, "list_chart_objects", json!({}))
                .result
                .unwrap()
                .as_array()
                .unwrap()
                .len(),
            50
        );
    }

    #[test]
    fn a_text_longer_than_allowed_and_a_taken_name_are_refused() {
        let mut store = open_store();
        let long = "字".repeat(201);
        let r = call(
            &mut store,
            "create_chart_object",
            json!({"symbol": "600519", "kind": "text", "at": {"time": "10:00", "price": "1"}, "text": long}),
        );
        assert!(r.result.unwrap_err().to_string().contains("太长"));
        call(
            &mut store,
            "create_chart_object",
            json!({"symbol": "600519", "kind": "hline", "price": "1", "name": "压力"}),
        )
        .result
        .unwrap();
        let r = call(
            &mut store,
            "create_chart_object",
            json!({"symbol": "600519", "kind": "hline", "price": "2", "name": "压力"}),
        );
        assert!(r.result.unwrap_err().to_string().contains("名称重复"));
    }

    #[test]
    fn a_time_that_is_not_a_bar_of_a_shown_day_gets_a_note_and_one_before_the_chart_too() {
        let mut store = open_store();
        let note = |store: &mut DrawingStore, when: &str| {
            let r = call(
                store,
                "create_chart_object",
                json!({"symbol": "600519", "kind": "vline", "time": when}),
            );
            r.result.unwrap()["notes"].clone()
        };
        assert_eq!(
            note(&mut store, "2026-12-09 09:20"),
            json!(["09:20 在开盘前，已对齐到 09:35"])
        );
        assert_eq!(
            note(&mut store, "2026-12-09 15:30"),
            json!(["15:30 在收盘后，已对齐到 15:00"])
        );
        assert_eq!(
            note(&mut store, "2026-12-12 10:00"),
            json!(["2026-12-12 10:00 在未来，按平日推算"])
        );
        assert_eq!(note(&mut store, "2026-12-09 10:35"), json!([]));
        let before = note(&mut store, "2026-11-20 10:35");
        assert!(
            before[0].as_str().unwrap().contains("比图表现在加载的历史还早"),
            "{before}"
        );
    }
}
