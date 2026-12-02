//! Colours.
//!
//! Buy is red and sell is blue everywhere in the window, following the A-share convention.
//! Warnings and rejections use a deeper red.

use egui::Color32;
use kunlun_client::{OrdStatus, Side};

use crate::model::log::LogLevel;
use crate::model::volume_tone::Tone;

/// Buy side.
pub const BUY: Color32 = Color32::from_rgb(240, 90, 90);
/// Sell side.
pub const SELL: Color32 = Color32::from_rgb(86, 156, 236);
/// Warning text and backgrounds.
pub const WARN: Color32 = Color32::from_rgb(220, 70, 60);
/// Background of the "TLS not verified" badge.
pub const WARN_BG: Color32 = Color32::from_rgb(160, 30, 30);
/// Hints and secondary text.
pub const HINT: Color32 = Color32::from_rgb(150, 150, 150);
/// Healthy state.
pub const OK: Color32 = Color32::from_rgb(90, 190, 120);
/// In-between state (connecting, pending).
pub const PENDING: Color32 = Color32::from_rgb(215, 190, 80);
/// The track of a task goal's progress bar (light grey); its progress is [`OK`].
pub const PROGRESS_BG: Color32 = Color32::from_gray(215);
/// Background of the risk columns of the plan tab: limits that refuse orders.
pub const RISK_BG: Color32 = Color32::from_rgba_unmultiplied_const(220, 70, 60, 20);
/// A price above its reference (red, the A-share convention).
pub const PRICE_UP: Color32 = Color32::from_rgb(230, 80, 70);
/// A price below its reference (green, the A-share convention).
pub const PRICE_DOWN: Color32 = Color32::from_rgb(70, 190, 110);
/// The line between two trading days on the chart.
pub const DAY_LINE: Color32 = Color32::from_rgb(120, 120, 120);
/// Background of the chart's placeholder days, the days viewed that have no bars loaded.
pub const PLACEHOLDER_BG: Color32 = Color32::from_rgba_unmultiplied_const(128, 128, 128, 20);
/// Background of the banner of a `warning` announcement (and of one of a severity this version
/// does not know).
pub const ANNOUNCE_WARNING_BG: Color32 = Color32::from_rgba_unmultiplied_const(215, 190, 80, 40);
/// Background of the banner of a `critical` announcement.
pub const ANNOUNCE_CRITICAL_BG: Color32 = Color32::from_rgba_unmultiplied_const(220, 70, 60, 40);
/// Duplicate / 43=Y / backfill flags.
pub const FLAG: Color32 = Color32::from_rgb(180, 140, 230);
/// Volume rows of the chart's profile inside the value area (yellow).
pub const VP_ROW_VA: Color32 = Color32::from_rgba_unmultiplied_const(251, 192, 45, 150);
/// The point of control of a segment (magenta).
pub const VP_POC: Color32 = Color32::from_rgb(230, 70, 230);
/// The value area's high and low of a segment (blue), and the mark of a segment that starts
/// before the plot.
pub const VP_LEVEL: Color32 = Color32::from_rgb(41, 98, 255);
/// Background of a segment's value area.
pub const VP_VA_BG: Color32 = Color32::from_rgba_unmultiplied_const(41, 98, 255, 28);
/// Background of a completed segment.
pub const VP_SEGMENT_BG: Color32 = Color32::from_rgba_unmultiplied_const(41, 98, 255, 13);
/// Background of the chart crosshair's price and time labels.
pub const CROSSHAIR_BG: Color32 = Color32::from_rgb(70, 74, 84);
/// Text of the chart crosshair's price and time labels.
pub const CROSSHAIR_TEXT: Color32 = Color32::WHITE;
/// Text of the labels of the chart's order lines, on the side's colour.
pub const ORDER_LABEL_TEXT: Color32 = Color32::WHITE;
/// Mark above a swing high.
pub const PIVOT_HIGH: Color32 = Color32::from_rgb(212, 165, 165);
/// Mark below a swing low.
pub const PIVOT_LOW: Color32 = Color32::from_rgb(143, 170, 220);

/// Volume rows of the chart's profile outside the value area: grey, lighter on a dark
/// background.
pub fn vp_row(dark_mode: bool) -> Color32 {
    if dark_mode {
        Color32::from_rgba_unmultiplied_const(120, 125, 140, 140)
    } else {
        Color32::from_rgba_unmultiplied_const(67, 70, 81, 120)
    }
}

/// The chart's average-cost line and its label text: orange, a deeper shade on a light background
/// so that the label keeps its contrast there.
pub fn cost_line(dark_mode: bool) -> Color32 {
    if dark_mode {
        Color32::from_rgb(255, 140, 0)
    } else {
        Color32::from_rgb(220, 105, 0)
    }
}

/// The chart's EC target line and its label text: yellow, a deeper shade on a light background so
/// that the label keeps its contrast there.
pub fn target_cost_line(dark_mode: bool) -> Color32 {
    if dark_mode {
        Color32::from_rgb(255, 214, 0)
    } else {
        Color32::from_rgb(176, 136, 0)
    }
}

/// Colour of a candle that rose (closed at or above its open) or fell, by its volume tone
/// (`None` for a bar without one): heavy bars brighter and more saturated (darker shades on a
/// light background), light bars an opaque pale tint of the same hue (the colour mixed towards
/// white), normal bars [`PRICE_UP`] and [`PRICE_DOWN`]. Every candle colour is opaque.
pub fn candle(rose: bool, tone: Option<Tone>, dark_mode: bool) -> Color32 {
    match (rose, tone, dark_mode) {
        (true, Some(Tone::Heavy), true) => Color32::from_rgb(255, 45, 45),
        (true, Some(Tone::Heavy), false) => Color32::from_rgb(200, 0, 0),
        (true, Some(Tone::Light), true) => Color32::from_rgb(235, 165, 160),
        (true, Some(Tone::Light), false) => Color32::from_rgb(242, 185, 180),
        (true, _, _) => PRICE_UP,
        (false, Some(Tone::Heavy), true) => Color32::from_rgb(0, 235, 110),
        (false, Some(Tone::Heavy), false) => Color32::from_rgb(0, 140, 50),
        (false, Some(Tone::Light), true) => Color32::from_rgb(160, 215, 180),
        (false, Some(Tone::Light), false) => Color32::from_rgb(175, 222, 192),
        (false, _, _) => PRICE_DOWN,
    }
}

/// Background of the new order form for the side picked: a dark red for buy and a dark blue for
/// sell on a dark background, pale shades of both on a light one.
pub fn order_bg(side: Side, dark_mode: bool) -> Color32 {
    match (side, dark_mode) {
        (Side::Buy, true) => Color32::from_rgb(62, 22, 24),
        (Side::Sell, true) => Color32::from_rgb(18, 32, 62),
        (Side::Buy, false) => Color32::from_rgb(255, 228, 228),
        (Side::Sell, false) => Color32::from_rgb(226, 236, 255),
    }
}

/// The side's words in the new order form: a bright red for buy and a bright blue for sell, deeper
/// shades on a light background.
pub fn side_bright(side: Side, dark_mode: bool) -> Color32 {
    match (side, dark_mode) {
        (Side::Buy, true) => Color32::from_rgb(255, 72, 72),
        (Side::Sell, true) => Color32::from_rgb(80, 160, 255),
        (Side::Buy, false) => Color32::from_rgb(215, 20, 20),
        (Side::Sell, false) => Color32::from_rgb(20, 90, 230),
    }
}

/// Colour of a side.
pub fn side(side: Option<Side>) -> Color32 {
    match side {
        Some(Side::Buy) => BUY,
        Some(Side::Sell) => SELL,
        None => HINT,
    }
}

/// Colour of a system log line by level. On a dark background these are the colours of
/// `scripts/utils/tail-color.sh` (ERROR bright red, WARN bright yellow, INFO bright green); a
/// light background gets darker shades of the same hues.
pub fn log_level(level: LogLevel, dark_mode: bool) -> Color32 {
    match (level, dark_mode) {
        (LogLevel::Error, true) => Color32::from_rgb(255, 85, 85),
        (LogLevel::Warn, true) => Color32::from_rgb(255, 255, 85),
        (LogLevel::Info, true) => Color32::from_rgb(85, 255, 85),
        (LogLevel::Error, false) => Color32::from_rgb(190, 30, 30),
        (LogLevel::Warn, false) => Color32::from_rgb(150, 110, 0),
        (LogLevel::Info, false) => Color32::from_rgb(20, 120, 40),
    }
}

/// Colour of an order status.
pub fn status(status: OrdStatus) -> Color32 {
    match status {
        OrdStatus::Rejected => WARN,
        OrdStatus::Filled => OK,
        OrdStatus::Canceled | OrdStatus::Expired | OrdStatus::DoneForDay => HINT,
        OrdStatus::PendingNew | OrdStatus::PendingCancel | OrdStatus::PendingReplace => PENDING,
        OrdStatus::New | OrdStatus::PartiallyFilled => Color32::LIGHT_GRAY,
    }
}
