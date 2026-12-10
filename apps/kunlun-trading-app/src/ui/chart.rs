//! Chart area above the tabs: the 5-minute bars of the new order form's A-share symbol over the
//! last trading days ([`crate::model::chart`]), with the volume profile anchored on swing
//! points and the volume tone of the bars.
//!
//! The time axis runs over the trading sessions of the shown days only (09:30–11:30 and
//! 13:00–15:00 Shanghai time, back to back, one day after the other): the midday break, the
//! nights, weekends and holidays take no room. The plot shows the chart's viewport, a part of
//! that axis: `span` days ending `offset` days before its anchor, the newest bar's end with room
//! for 12 more bars after it (`KUNLUN_GUI_CHART_PAD_BARS`). So the plot that follows the newest
//! bar keeps that room on its right, during the session and after the close alike, where the
//! labels of the open orders sit. Placeholder days in
//! front of the shown days stand for what the viewport reaches beyond them, on a faint
//! background that says `Loading…` while a larger window waits for the viewport to settle or
//! loads, or while a load that had fewer days than asked for is tried again, and `No earlier
//! data` once the bar store showed that it has no earlier bars (nothing more after another failed
//! load; the chart says above the bars that it keeps trying). Only the bars, segments,
//! swing points and labels on the plot are drawn, and the price range is that of the bars on the
//! plot, with the previous close while the last day is on it, times the price zoom.
//!
//! With one day on the axis it is labelled at the open, where the two sessions join
//! (`11:30/13:00`), every hour in between and at the close. With several, a day's start is
//! labelled with its date and weekday (`10/28 (Wed)`, `10/28 (三)`) every few days, counted back
//! from the newest day so that it is always labelled and two labels are at least 90 px apart
//! (placeholder days have none), and the times inside the days as well once a day is wide
//! enough. A thin line separates every two days while a day is at least 6 px wide, otherwise
//! only the labelled days. The hover and segment lines write a bar's date the same way (`10/29
//! 10:50`). The bars of the warm-up days in front of the shown ones are loaded but not drawn.
//! Each bar is a candle: body from open to close, wick from low to high, red when it closed at
//! or above its open and green below (the A-share convention). The newest bar is not drawn
//! while it is still forming (the top-right corner still shows its latest price); every bar that a newer one follows has ended and is drawn. Horizontal price gridlines
//! are labelled on the right, and the previous close is a dashed line across the last day.
//!
//! **Volume profile** (computed over every loaded bar, warm-up days included): each segment
//! between two swing points that reaches the plot has a faint background over its price range
//! and a stronger one over its value area, and its volume rows grow rightwards from its left
//! end, the fullest row as long as a share of the segment's width in pixels (30 % unless
//! configured; at least 12 px, never more than the segment), every row against the segment's own
//! fullest one. Rows inside the value area are yellow, the others grey; the point of control is a
//! magenta line and the value area's high and low are blue lines across the segment, over the
//! candles. A segment that starts before the shown days on the plot (left of the plot, or on a
//! warm-up day) starts where they start, marked by a short dashed vertical line, its rows as
//! long as its whole width makes them (cut at its right end). The developing segment, from the
//! last swing point to the newest bar, has no background of its own, paler rows and dashed
//! lines while its trading day is open; once the day has closed (the newest bar is the day's
//! final 15:00 bar, [`day_closed`]) it is drawn like a completed segment, also overnight and on
//! days without trading, until the next trading day's first bar comes. Its segment line keeps
//! calling it developing. Swing points of the shown bars are small triangles above the high of a
//! swing high and below the low of a swing low. While the bars have no swing point yet the plot
//! says so in its top-left corner.
//!
//! **Open orders** ([`crate::model::order_lines`]): every open A-share limit order of the shown
//! symbol, one waiting in the off-hours queue included, is a thin solid line across the whole
//! plot at its limit price, red for buys and blue for sells, over the candles and the profile;
//! orders of one side at one price share a line. At the plot's right end the line has a label in a
//! box of its colour, `3@1455.00` (the open quantity in lots and the price), in the room kept
//! right of the newest bar. A price outside the plot's price range has no line: its label sits at
//! the right of the plot's top or bottom edge with a triangle pointing towards the price. A label
//! that would cover another sits left of it. The
//! lines come from the order list every frame, so another symbol shows its own orders and a
//! filled or cancelled order's line goes at once.
//!
//! **Average cost** ([`crate::model::cost_line`]): while the positions tab lists an A-share cash
//! position in the shown symbol, an orange solid line twice as thick as an order line runs across
//! the whole plot at the position's average cost, fees included (EC). Its label, `EC 6@1438.74` (the
//! quantity in signed lots and the average cost, as the positions tab shows them), sits at the
//! middle of the plot in a box of the chart's background framed in orange, its text orange: just
//! below the line for a long position, just above it for a short one. A cost outside the plot's
//! price range has no line: its label sits at the middle of the plot's top or bottom edge with a
//! triangle pointing towards it, and the range is not widened for it. The line lies over the
//! candles and under the order lines, its label over them. It comes from the positions every
//! frame, so it follows each refresh of the positions and goes when the position is closed.
//!
//! **EC target**: while the shown symbol has open orders, a yellow dashed line as thick as the EC
//! line marks the average cost the position would have once they all filled at their limit prices
//! (ECT), labelled `ECT 30@1652.10` the same way, its box framed in yellow; a label that would cover
//! the EC label moves right of it (left of it when the plot has no room there). It is worked out
//! from the order list and the positions every frame, so every order, fill and refresh moves it;
//! without open orders, or when they would leave the position flat, there is none.
//!
//! **1 day EC**: while the day's fills added to the position in the shown symbol, an orange solid
//! line half as thick as the EC line (as thin as an order line) marks their average cost, fees
//! included (1dEC, [`crate::model::cost_line::day_cost`]), labelled `1dEC 10@1705.00` like EC, its
//! box framed in orange; a label that would cover the EC or ECT label moves beside them. It comes
//! from the positions answers, so it follows each refresh of the positions; after the close it
//! stays until 08:00 Shanghai time of the next day, past the position service's new day, then goes
//! until the new day's fills make another ([`crate::model::cost_line::DayCosts`]).
//!
//! **Fills** ([`crate::model::fill_marks`]): every fill of the account in the shown symbol is an
//! arrow on the bar its time falls in, the tip just off its price: a red arrow pointing up just
//! below the price for a buy, a blue one pointing down just above it for a sell, framed in the
//! chart's background so that it stands out on a candle. Buys and sells are not matched; a fill of
//! the forming bar sits where that bar will be, one outside the sessions on the nearest bar (the
//! opening call auction's on the first). The arrows lie over the candles, the profile and the swing
//! points and under the order and cost lines. They come from the execution reports (a fill appears
//! at once), the day's reports after the login, and the server's fill history as far back as the
//! chart has bars (read once per symbol and stretch of days, [`TradingApp::sync_fills`]), so loading
//! earlier days brings their fills too.
//!
//! **Lines of a host** ([`crate::model::extra_layer`]): a host that embeds the chart can ask for
//! more lines of a symbol, each with a price, a label and a colour, solid or dashed, over the order
//! lines. A line crosses the whole plot; its label sits in a box of its colour at the plot's left end
//! (a label that would cover another moves right of it), and a price outside the plot's range has
//! no line, its label sits at the left of the top or bottom edge with a triangle pointing towards
//! it. The lines never change the price range. Without any, nothing more is drawn.
//!
//! **Objects of a host** ([`crate::model::chart_objects`], drawn by [`super::chart_objects`]): a host
//! can also ask for lines, rectangles, texts and arrows (drawn as a fill's, in any colour and pointing
//! any way) of a symbol, placed by time and price. Objects that
//! lie under the candles (`background`, mostly filled rectangles) are drawn after the volume profile's
//! backgrounds and before the previous close; the others over the candles and the fills and under the
//! order and cost lines, so that trading information stays over the player's marks; the labels of the
//! objects, the price boxes of horizontal lines and the handles of the selected object lie over all
//! lines, under the crosshair. They never change the price range. Without any, nothing more is drawn.
//! The pointer works on them too: with a drawing tool picked it draws, without one it picks an
//! object, moves it by its body and reshapes it by its handles. What it uses is kept from the
//! viewport (no panning, zooming, reset by a double click, nor a right click's price into the order
//! form), and the viewport behaves as it always did everywhere else.
//!
//! **Volume tone** (always drawn unless `KUNLUN_GUI_VOL_TONE=0`): a final bar with heavy volume
//! against its average is drawn in a brighter, more saturated red or green, one with light volume
//! in a pale tint of its usual colour; other bars keep their colour. The header switches the
//! profile on and off; with the profile off and the tone switched off in the settings the bars
//! are drawn in their plain colours only.
//!
//! **Header**: the first row holds the title, which names the symbol (`贵州茅台 (600519)` with the
//! instrument master's name, the code alone without one) and the days the plot
//! reaches into with their weekdays (`2026/11/9 (一) ~ 2026/11/16 (一)`, the day alone when the plot
//! shows one) and the chart's name (`5 分`), followed by `Days loaded 2/5` when fewer of the days
//! the viewport reaches have bars and no larger load waits or runs, and the last price with its
//! change against the previous close (or the last day's first open when the previous close is
//! unknown) on the right. The second row shows the hovered bar: its time (with the date when
//! several days are shown), prices and volume (in lots, 1 lot = 100 shares), and with the tone
//! switched on its volume against the average (`Vol/MA 2.31× Heavy`, the word only for heavy and
//! light bars, nothing for a bar that is not final); on its right sit the **Stick right**
//! checkbox, the checkbox of the profile and the **Parameters** button of the profile. The
//! header shows no number of days: the wheel zooms, and over the chart the left arrow key adds a
//! day (earlier history) and the right one takes one away (held, they repeat), 1 to 250 days, the
//! plot's right edge kept. The third row shows the
//! hovered bar's segment with the profile switched on: its first and last bar, how many bars,
//! the point of control, the value area and the volume, or that it has no profile; a swing point
//! that ends one segment and starts the next shows the next.
//!
//! **Volume profile parameters**: the **Parameters** button opens a popup below it with the bars
//! left and right of a swing point (2 to 50 each), the price rows of a segment (10 to 100), the
//! value area's share (1 to 100 %) and the length of a segment's fullest row (10 to 100 % of its
//! width), each with a hint; a change applies at once (the profile is computed again) and lasts
//! while the App runs. **Reset** goes back to the settings' values (`KUNLUN_GUI_VP_*`, one
//! `KUNLUN_GUI_VP_PIVOT` for both sides). A click outside the popup, the button again or Escape
//! closes it.
//!
//! **Stick right** (ticked unless `KUNLUN_GUI_CHART_STICK_RIGHT=0`): while ticked, a plot moved
//! back from the newest bar goes back to it, the number of days kept, once it has neither moved
//! (up and down included) nor been held by the pointer for 3 seconds
//! ([`ChartState::stick_right_in`]); ticking it moves the plot back at once. Prices moved up or
//! down go back to the middle of the bars' range with it (their zoom kept) only when the plot lay
//! more than 5 % of its width back in time ([`ChartState::back_to_latest`]), so a drag meant up or
//! down keeps its prices. While ticked, the
//! wheel and a pinch also zoom around the plot's right
//! edge instead of the pointer ([`ChartViewport::zoom_at`]), so a plot at the newest bar keeps it
//! in view and only its left edge moves. Unticked, the plot stays where it is moved.
//!
//! **Moving over the plot**: dragging with the left button pans, sideways through time (dragging
//! to the right shows earlier bars) and up and down through the prices (the candles follow the
//! pointer, so dragging down shows higher prices; the middle of the bars' range stays on the plot,
//! [`crate::model::price_zoom::PriceZoom::panned`]); the pointer is a grabbing hand meanwhile (four
//! arrows on Windows). The mouse wheel zooms around the
//! pointer, or around the right edge with **Stick right** ticked (a notch up shows 1.15 times
//! fewer days, a notch down 1.15 times more; so do a pinch
//! and the wheel with Ctrl held), a horizontal scroll (or the wheel with Shift held) pans, and a
//! double click goes back to the configured number of days at the newest bar and moves the prices
//! back to the middle of the bars' range, their zoom kept. The wheel's scroll
//! stays with the chart, and the chart never takes the keyboard focus, so the arrow keys keep
//! working over it.
//!
//! **Zooming the prices** ([`crate::model::price_zoom`]): a vertical drag on the price axis right of
//! the plot (the pointer is a vertical resize arrow over it) shows fewer or more prices around the
//! plot's middle, the time axis kept: from the axis's upper half upwards shows fewer prices and
//! downwards more, from its lower half the other way round, twice or half as many every 100 px.
//! The factor is against the range the bars fill, so the prices still follow the bars as the plot
//! moves through time. A double click on the axis fits them to the bars again (no zoom, not moved
//! up or down), and so does another symbol; the plot's double click only moves them back to the
//! middle.
//!
//! **Crosshair**: over the plot the pointer is a crosshair; a horizontal line follows the pointer
//! with its price, rounded to the A-share tick, in a box on the price axis, and a vertical line
//! snaps to the nearest drawn bar with the bar's `M/D HH:MM` in a box on the time axis (no
//! vertical line where no bar is near). A right click puts that price into the new order form,
//! whose A-share symbol the chart shows; a double right click puts it into the replace form as its
//! new price instead, the new order form keeping the price it had before
//! ([`crate::model::chart_clicks`]). Either opens the left panel's `交易`.
//!
//! Without bars the plot says why: no A-share symbol in the form, loading, no bars on the day
//! yet, or, while loads do not succeed, that it keeps trying to load the price data with the
//! seconds until the next try (`尝试加载价格数据中… 3 秒后重试`; the reason of the failure is in the
//! system log); a failed load whose day still gets pushed values says so above the bars instead,
//! and so does a retry that is running (without the seconds).

use std::time::Duration;

use egui::{
    Align, Align2, Button, Color32, CursorIcon, DragValue, Event, FontId, Grid, Key, Layout, Modifiers, Painter,
    PointerButton, Popup, PopupCloseBehavior, Pos2, Rect, RectAlign, Response, RichText, Sense, Shape, Stroke,
    StrokeKind, Ui, UiBuilder, Vec2,
};
use kunlun_client::{BarItem, Lang, Market, Price, Side};

use super::chart_objects::{self, Claim, Layer};
use crate::app::{ChartView, TradingApp};
use crate::i18n::{weekdays, Texts};
use crate::model::chart::{
    bar_day, day_closed, tick_price, value_at, visible_bars, weekday_index, Anchor, AxisLabel, BarPeriod,
    ChartIndicators, ChartLoad, ChartState, ChartViewport, LoadFailure, BAR_MINUTES, BAR_PERIOD,
};
use crate::model::chart_objects::ArrowDir;
use crate::model::cost_line::{cost_lines, label_top, CostLine, Edge};
use crate::model::extra_layer::ExtraLine;
use crate::model::input::{cna_price, CNA_PRICE_SCALE};
use crate::model::instruments::InstrumentBook;
use crate::model::lots::format_lots;
use crate::model::market::Change;
use crate::model::order_lines::{order_lines, OrderLine};
use crate::model::positions::rows;
use crate::model::price_zoom::PriceZoom;
use crate::model::timefmt::now_us;
use crate::model::volume_profile::{
    tick_value, width_percent, width_share, Segment, PIVOT_BARS, PROFILE_ROWS, VA_PERCENT, WIDTH_PERCENT,
};
use crate::model::volume_tone::{ratio, Tone};
use crate::theme;

/// Horizontal price gridlines.
const GRID_LINES: usize = 5;

/// Height of the header above the plot: the title, the hovered bar with the controls, and the
/// hovered bar's segment.
const HEADER: f32 = 58.0;

/// Top of the header's second row (the hovered bar and the controls).
const ROW2_TOP: f32 = 21.0;

/// Height of the header's second row.
const ROW2_HEIGHT: f32 = 18.0;

/// Top of the header's third row (the hovered bar's segment).
const ROW3_TOP: f32 = 41.0;

/// Least length of a segment's fullest row in pixels, unless the segment is narrower.
const MIN_ROW_PX: f32 = 12.0;

/// Rows shorter than this many pixels are not drawn.
const MIN_ROW_LEN: f32 = 0.5;

/// Pixels from the pointer within which the crosshair's vertical line snaps to a bar (at least
/// one bar's slot).
const SNAP_PX: f32 = 16.0;

/// Days across the plot after one notch of the mouse wheel down, against before it (one notch up
/// divides by it).
const WHEEL_ZOOM: f64 = 1.15;

/// Room of the triangle in front of the label of an order line whose price is off the plot.
const ORDER_ARROW_W: f32 = 10.0;

/// Pixels between a fill's price and the tip of its arrow.
const FILL_GAP: f32 = 2.0;
/// Half the width of the head of a fill's arrow.
const FILL_HEAD_HALF: f32 = 5.0;
/// Length of the head of a fill's arrow.
const FILL_HEAD_LEN: f32 = 6.0;
/// Width and length of the shaft of a fill's arrow.
const FILL_SHAFT: (f32, f32) = (3.0, 6.0);

/// Width of the average-cost line: twice that of an order line.
const COST_LINE_WIDTH: f32 = 2.0;
/// Width of the 1dEC line: half that of EC.
const DAY_COST_LINE_WIDTH: f32 = 1.0;

/// Where the chart drew its plot and which prices it showed from its bottom to its top.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct PlotScale {
    /// The plot
    pub rect: Rect,
    /// Price at the plot's bottom
    pub lo: f64,
    /// Price at the plot's top
    pub hi: f64,
}

impl PlotScale {
    /// The price at height `y`, rounded to the A-share tick (at least one tick).
    pub fn price_at(&self, y: f32) -> Option<Price> {
        tick_price(
            value_at(y, self.rect.top(), self.rect.bottom(), self.lo, self.hi),
            CNA_PRICE_SCALE,
        )
    }
}

/// `text` in a small filled box placed by `align` against `anchor` and kept inside `bounds`.
fn boxed_label(painter: &Painter, anchor: Pos2, align: Align2, text: String, bounds: Rect) {
    let galley = painter.layout_no_wrap(text, FontId::monospace(11.0), theme::CROSSHAIR_TEXT);
    let pad = Vec2::new(4.0, 2.0);
    let r = align.anchor_size(anchor, galley.size() + 2.0 * pad);
    let dx = (bounds.left() - r.left()).max(0.0) + (bounds.right() - r.right()).min(0.0);
    let dy = (bounds.top() - r.top()).max(0.0) + (bounds.bottom() - r.bottom()).min(0.0);
    let r = r.translate(Vec2::new(dx, dy));
    painter.rect_filled(r, 2.0, theme::CROSSHAIR_BG);
    painter.galley(r.min + pad, galley, theme::CROSSHAIR_TEXT);
}

/// Shanghai date and time of a bar in the hover and segment lines, the month and day without
/// leading zeros (`10/29 10:50`).
const DATED: &str = "%-m/%-d %H:%M";

/// `10/28 (Wed)`: a date label of the time axis with its weekday in `lang`.
fn axis_text(lang: Lang, label: &AxisLabel) -> String {
    match label.weekday.and_then(|w| weekdays(lang).get(w)) {
        Some(name) => format!("{} ({name})", label.text),
        None => label.text.clone(),
    }
}

/// `2026/11/9 (一)`: a `YYYYMMDD` day of the title, the month and day without leading zeros, with
/// its weekday in `lang`; the number itself when it is no date.
fn dated_day(lang: Lang, day: u32) -> String {
    match weekday_index(day).and_then(|w| weekdays(lang).get(w)) {
        Some(name) => format!("{}/{}/{} ({name})", day / 10_000, (day / 100) % 100, day % 100),
        None => day.to_string(),
    }
}

/// Opacity of the developing segment's rows against a completed segment's while its trading
/// day is open.
const DEVELOPING_FADE: f32 = 0.6;

/// Gap in pixels between a bar's high (low) and the mark of its swing point.
const PIVOT_GAP: f32 = 4.0;

/// Screen value of a price (drawing only; prices themselves stay integers).
pub(crate) fn value(p: Price) -> f64 {
    p.mantissa as f64 / 10f64.powi(i32::from(p.scale))
}

/// Why the chart has no bars to draw, or `None` when it shows bars normally. While loads do not
/// succeed it says that it keeps trying, with the seconds until the next try at `now_us`
/// (`尝试加载价格数据中… 3 秒后重试`), or without them while a retry runs; the reason of the
/// failure is left to the system log.
pub(crate) fn message(t: &Texts, chart: &ChartState, now_us: u64) -> Option<String> {
    match &chart.load {
        ChartLoad::Idle => Some(t.chart_no_symbol.to_string()),
        ChartLoad::Loading if chart.failures > 0 => Some(t.chart_trying.to_string()),
        ChartLoad::Loading if chart.bars.is_empty() => Some(t.chart_loading.to_string()),
        ChartLoad::Loading => None,
        ChartLoad::Failed(_) => Some(match chart.retry_in(now_us) {
            Some(us) => format!(
                "{} {}",
                t.chart_trying,
                t.chart_retry_in.replace("{s}", &us.div_ceil(1_000_000).to_string())
            ),
            None => t.chart_trying.to_string(),
        }),
        ChartLoad::Ready if chart.bars.is_empty() => Some(t.chart_empty.to_string()),
        ChartLoad::Ready => None,
    }
}

/// `紫金矿业 (601899) 2026/11/9 (一) ~ 2026/11/16 (一) · 5 分`: the symbol with the name `book`
/// gives it (the code alone without one), the shown days the viewport reaches into with their
/// weekdays in `lang` (the first and the last when several are, the one alone when it is one, the
/// chart's day when no day is shown) and the bar period ([`period_text`]: `M5` in English).
pub(crate) fn title(t: &Texts, lang: Lang, chart: &ChartState, book: &InstrumentBook) -> String {
    let span = match chart.visible_days().as_slice() {
        [] if chart.shown_days().is_empty() && chart.day != 0 => Some((chart.day, chart.day)),
        [] => None,
        [only] => Some((*only, *only)),
        [first, .., last] => Some((*first, *last)),
    };
    let days = span.map(|(first, last)| {
        if first == last {
            dated_day(lang, first)
        } else {
            format!("{} ~ {}", dated_day(lang, first), dated_day(lang, last))
        }
    });
    let period = period_text(t, BAR_PERIOD);
    match (chart.symbol.as_deref().map(|s| book.label(s)), days) {
        (Some(symbol), Some(days)) => format!("{symbol} {days} · {period}"),
        (Some(symbol), None) => format!("{symbol} · {period}"),
        (None, _) => period.to_string(),
    }
}

/// The name of a bar period: the platforms' code in English (`M5`, `H1`, `D1`, `MN1`), the length
/// in Chinese (`5 分`, `1 小时`, `日线`, `月线`).
pub(crate) fn period_text(t: &Texts, period: BarPeriod) -> &'static str {
    match period {
        BarPeriod::M1 => t.period_m1,
        BarPeriod::M5 => t.period_m5,
        BarPeriod::M15 => t.period_m15,
        BarPeriod::M30 => t.period_m30,
        BarPeriod::H1 => t.period_h1,
        BarPeriod::H4 => t.period_h4,
        BarPeriod::H8 => t.period_h8,
        BarPeriod::D1 => t.period_d1,
        BarPeriod::W1 => t.period_w1,
        BarPeriod::MN1 => t.period_mn1,
    }
}

/// `Days loaded 2/5` once a chart whose viewport reaches several days has loaded bars on fewer
/// of them, and no larger load waits or runs; `None` otherwise.
pub(crate) fn days_loaded(t: &Texts, chart: &ChartState) -> Option<String> {
    let (shown, needed) = (chart.shown_days().len(), usize::from(chart.needed_days()));
    let answered = matches!(
        chart.load,
        ChartLoad::Ready | ChartLoad::Failed(LoadFailure::Short { .. })
    );
    let short = needed > 1 && shown < needed && !chart.bars.is_empty() && answered && !chart.wants_more();
    short.then(|| format!("{} {shown}/{needed}", t.chart_days_loaded))
}

/// Open of the first bar of the last shown day.
fn last_day_open(chart: &ChartState) -> Option<Price> {
    let last = *chart.shown_days().last()?;
    chart
        .bars
        .iter()
        .rev()
        .take_while(|b| bar_day(b.bar_end_us) >= last)
        .last()
        .map(|b| b.open)
}

/// Whether a bar closed at or above its open.
fn rose(b: &BarItem) -> bool {
    !b.close.cmp_value(&b.open).is_lt()
}

/// `10:35  O 1700.00  H 1712.00  L 1699.00  C 1710.00  Vol 123 lots`: the volume (shares from
/// the source) in lots; with `dated` the time starts with the date (`11/2 10:35`).
pub(crate) fn bar_text(t: &Texts, b: &BarItem, dated: bool) -> String {
    let format = if dated { DATED } else { "%H:%M" };
    let time = kunlun_client::utc_to_market_local(Market::CnA, b.bar_end_us)
        .map_or_else(String::new, |l| l.format(format).to_string());
    let p = |v: Price| cna_price(v);
    format!(
        "{time}  O {}  H {}  L {}  C {}  {} {}",
        p(b.open),
        p(b.high),
        p(b.low),
        p(b.close),
        t.chart_volume,
        format_lots(b.volume)
    )
}

/// `Vol/MA 2.31× Heavy`: the volume of bar `index` of `bars` against its average of `ma_len`
/// bars, with the tone's word for a heavy or light bar; `None` for a bar that is not final or
/// has no average.
pub(crate) fn tone_text(
    t: &Texts,
    ind: &ChartIndicators,
    bars: &[BarItem],
    ma_len: usize,
    index: usize,
) -> Option<String> {
    let tone = (*ind.tones.get(index)?)?;
    let volumes: Vec<u64> = bars.iter().map(|b| b.volume).collect();
    let r = ratio(&volumes, index, ma_len)?;
    Some(match tone {
        Tone::Heavy => format!("{} {r:.2}× {}", t.chart_tone_ratio, t.chart_tone_heavy),
        Tone::Light => format!("{} {r:.2}× {}", t.chart_tone_ratio, t.chart_tone_light),
        Tone::Normal => format!("{} {r:.2}×", t.chart_tone_ratio),
    })
}

/// `Segment 10/30 13:05–11/2 10:40 · 37 bars · POC 1712.35 · VA 1709.80–1715.10 · Vol 1234`:
/// the segment bar `index` of `bars` lies in (the next one for a swing point between two), from
/// its first to its last bar's end time, its point of control and value area in the
/// indicators' scale and its volume in lots; `Developing · ` in front for the developing
/// segment, `· no profile` instead of the levels for a segment without rows. `None` before the
/// first swing point.
pub(crate) fn segment_line(t: &Texts, ind: &ChartIndicators, bars: &[BarItem], index: usize) -> Option<String> {
    let s = ind.profiles.segment_at(index)?;
    let time = |i: usize| {
        let local = bars
            .get(i)
            .and_then(|b| kunlun_client::utc_to_market_local(Market::CnA, b.bar_end_us));
        local.map_or_else(String::new, |l| l.format(DATED).to_string())
    };
    let mut line = String::new();
    if s.confirm.is_none() {
        line.push_str(&format!("{} · ", t.chart_vp_developing));
    }
    line.push_str(&format!(
        "{} {}–{} · {} {}",
        t.chart_vp_segment,
        time(s.x1),
        time(s.x2),
        s.x2 + 1 - s.x1,
        t.chart_vp_bars
    ));
    match &s.rows {
        None => line.push_str(&format!(" · {}", t.chart_vp_none)),
        Some(rows) => {
            let price = |ticks: i64| {
                Price::new(ticks, ind.scale).map_or_else(|| ticks.to_string(), |p| cna_price(p).to_string())
            };
            let (poc, vah, val) = rows.levels_ticks();
            line.push_str(&format!(
                " · {} {} · {} {}–{} · {} {}",
                t.chart_vp_poc,
                price(poc),
                t.chart_vp_va,
                price(val),
                price(vah),
                t.chart_volume,
                format_lots(rows.volume)
            ));
        }
    }
    Some(line)
}

/// The header's controls, right-aligned in `row`: the **Parameters** button of the volume profile
/// with its popup ([`vp_params`]), the checkbox of the profile, which changes the drawing only, and
/// the checkbox of "stick right", whose ticking moves a viewport moved back from the newest day's
/// end back there, and moved prices back to the middle, from `now_us` on. `shown` is the view they change and `startup` the one the
/// settings asked for, which the parameters' reset goes back to. Returns the room they take.
fn controls(
    ui: &mut Ui,
    row: Rect,
    t: &Texts,
    chart: &mut ChartState,
    (shown, startup): (&mut ChartView, &ChartView),
    now_us: u64,
) -> Rect {
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(row)
            .layout(Layout::right_to_left(Align::Center)),
    );
    let params = child.button(t.chart_vp_params).on_hover_text(t.chart_vp_params_hint);
    Popup::from_toggle_button_response(&params)
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .align(RectAlign::BOTTOM_END)
        .show(|ui| vp_params(ui, t, shown, startup));
    child.checkbox(&mut shown.vp_enabled, t.chart_vp);
    let stick = child
        .checkbox(&mut shown.stick_right, t.chart_stick_right)
        .on_hover_text(t.chart_stick_right_hint);
    if stick.changed() && shown.stick_right {
        chart.back_to_latest(now_us);
    }
    child.min_rect()
}

/// The popup of the indicators' parameters: the bars left and right of a swing point, the price
/// rows of a segment, the value area's share and the length of a segment's fullest row in
/// `shown`, each inside the range the settings accept and applied at once in a field twice the
/// usual width, and a button that goes back to `startup`'s (enabled while they differ).
fn vp_params(ui: &mut Ui, t: &Texts, shown: &mut ChartView, startup: &ChartView) {
    ui.label(RichText::new(t.chart_vp_params_title).strong());
    ui.add_space(4.0);
    Grid::new("chart_vp_params")
        .num_columns(2)
        .spacing([12.0, 6.0])
        .show(ui, |ui| {
            // A number field is as wide as the interaction size: twice that here.
            ui.spacing_mut().interact_size.x *= 2.0;
            for (label, hint, value) in [
                (t.chart_vp_left, t.chart_vp_left_hint, &mut shown.vp.left),
                (t.chart_vp_right, t.chart_vp_right_hint, &mut shown.vp.right),
            ] {
                ui.label(label).on_hover_text(hint);
                ui.add(DragValue::new(value).range(PIVOT_BARS).speed(0.2));
                ui.end_row();
            }
            ui.label(t.chart_vp_rows).on_hover_text(t.chart_vp_rows_hint);
            ui.add(DragValue::new(&mut shown.vp.rows).range(PROFILE_ROWS).speed(0.2));
            ui.end_row();
            let mut va = shown.vp.va_percent();
            ui.label(t.chart_vp_va_share).on_hover_text(t.chart_vp_va_share_hint);
            if ui
                .add(DragValue::new(&mut va).range(VA_PERCENT).speed(0.2).suffix(" %"))
                .changed()
            {
                shown.vp = shown.vp.with_va_percent(va);
            }
            ui.end_row();
            let mut width = width_percent(shown.vp_width);
            ui.label(t.chart_vp_row_width).on_hover_text(t.chart_vp_row_width_hint);
            if ui
                .add(DragValue::new(&mut width).range(WIDTH_PERCENT).speed(0.2).suffix(" %"))
                .changed()
            {
                shown.vp_width = width_share(width);
            }
            ui.end_row();
        });
    ui.add_space(4.0);
    let changed = (shown.vp, shown.vp_width) != (startup.vp, startup.vp_width);
    if ui
        .add_enabled(changed, Button::new(t.chart_vp_reset))
        .on_hover_text(t.chart_vp_reset_hint)
        .clicked()
    {
        (shown.vp, shown.vp_width) = (startup.vp, startup.vp_width);
    }
}

/// Draws `lines` on the plot: a thin line of the side's colour across the whole plot at each
/// price whose height `y_of` puts on it (drawn with `on_plot`), and the line's label in a box of
/// that colour at the plot's right end. The label of a price above or below the plot sits at the
/// right of its top or bottom edge with a triangle pointing towards the price. A label that would
/// cover one already placed moves left of it.
fn draw_order_lines(painter: &Painter, on_plot: &Painter, plot: Rect, lines: &[OrderLine], y_of: &dyn Fn(f64) -> f32) {
    let pad = Vec2::new(4.0, 2.0);
    let mut placed: Vec<Rect> = Vec::new();
    for line in lines {
        let color = theme::side(Some(line.side));
        let y = y_of(value(line.price));
        // `Some(true)` above the plot, `Some(false)` below it.
        let off = if y < plot.top() {
            Some(true)
        } else if y > plot.bottom() {
            Some(false)
        } else {
            None
        };
        if off.is_none() {
            on_plot.hline(plot.x_range(), y, Stroke::new(1.0_f32, color));
        }
        let galley = painter.layout_no_wrap(line.label(), FontId::monospace(11.0), theme::ORDER_LABEL_TEXT);
        let arrow = if off.is_some() { ORDER_ARROW_W } else { 0.0 };
        let size = galley.size() + 2.0 * pad + Vec2::new(arrow, 0.0);
        let mid = y.clamp(
            plot.top() + size.y / 2.0,
            (plot.bottom() - size.y / 2.0).max(plot.top() + size.y / 2.0),
        );
        let mut r = Rect::from_min_size(Pos2::new(plot.right() - 4.0 - size.x, mid - size.y / 2.0), size);
        // Each move puts the label left of one it covered, so this ends.
        while let Some(left) = placed
            .iter()
            .filter(|p| p.intersects(r))
            .map(|p| p.left())
            .reduce(f32::min)
        {
            r = r.translate(Vec2::new(left - 4.0 - r.right(), 0.0));
        }
        placed.push(r);
        painter.rect_filled(r, 2.0, color);
        painter.galley(r.min + pad + Vec2::new(arrow, 0.0), galley, theme::ORDER_LABEL_TEXT);
        if let Some(up) = off {
            let c = Pos2::new(r.left() + pad.x + 4.0, r.center().y);
            let points = if up {
                vec![
                    Pos2::new(c.x, c.y - 4.0),
                    Pos2::new(c.x + 4.0, c.y + 3.0),
                    Pos2::new(c.x - 4.0, c.y + 3.0),
                ]
            } else {
                vec![
                    Pos2::new(c.x - 4.0, c.y - 3.0),
                    Pos2::new(c.x + 4.0, c.y - 3.0),
                    Pos2::new(c.x, c.y + 4.0),
                ]
            };
            painter.add(Shape::convex_polygon(points, theme::ORDER_LABEL_TEXT, Stroke::NONE));
        }
    }
}

/// Draws the lines a host asked for ([`ExtraLine`]): a line across the whole plot at each price
/// whose height `y_of` puts on it (drawn with `on_plot`), solid or dashed in the line's colour, and
/// the line's label in a box of that colour at the plot's left end, where the labels of the order
/// lines are not. The label of a price above or below the plot sits at the left of its top or
/// bottom edge with a triangle pointing towards the price, and the line itself is not drawn. A label
/// that would cover one already placed moves right of it.
fn draw_extra_lines(painter: &Painter, on_plot: &Painter, plot: Rect, lines: &[&ExtraLine], y_of: &dyn Fn(f64) -> f32) {
    let pad = Vec2::new(4.0, 2.0);
    let mut placed: Vec<Rect> = Vec::new();
    for line in lines {
        let color = Color32::from_rgb(line.rgb[0], line.rgb[1], line.rgb[2]);
        let y = y_of(value(line.price));
        // `Some(true)` above the plot, `Some(false)` below it.
        let off = if y < plot.top() {
            Some(true)
        } else if y > plot.bottom() {
            Some(false)
        } else {
            None
        };
        if off.is_none() {
            let stroke = Stroke::new(1.0_f32, color);
            if line.dashed {
                on_plot.extend(Shape::dashed_line(
                    &[Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)],
                    stroke,
                    8.0,
                    5.0,
                ));
            } else {
                on_plot.hline(plot.x_range(), y, stroke);
            }
        }
        let galley = painter.layout_no_wrap(line.label.clone(), FontId::monospace(11.0), theme::ORDER_LABEL_TEXT);
        let arrow = if off.is_some() { ORDER_ARROW_W } else { 0.0 };
        let size = galley.size() + 2.0 * pad + Vec2::new(arrow, 0.0);
        let mid = y.clamp(
            plot.top() + size.y / 2.0,
            (plot.bottom() - size.y / 2.0).max(plot.top() + size.y / 2.0),
        );
        let mut r = Rect::from_min_size(Pos2::new(plot.left() + 4.0, mid - size.y / 2.0), size);
        // Each move puts the label right of one it covered, so this ends.
        while let Some(right) = placed
            .iter()
            .filter(|p| p.intersects(r))
            .map(|p| p.right())
            .reduce(f32::max)
        {
            r = r.translate(Vec2::new(right + 4.0 - r.left(), 0.0));
        }
        placed.push(r);
        painter.rect_filled(r, 2.0, color);
        painter.galley(r.min + pad + Vec2::new(arrow, 0.0), galley, theme::ORDER_LABEL_TEXT);
        if let Some(up) = off {
            let c = Pos2::new(r.left() + pad.x + 4.0, r.center().y);
            let points = if up {
                vec![
                    Pos2::new(c.x, c.y - 4.0),
                    Pos2::new(c.x + 4.0, c.y + 3.0),
                    Pos2::new(c.x - 4.0, c.y + 3.0),
                ]
            } else {
                vec![
                    Pos2::new(c.x - 4.0, c.y - 3.0),
                    Pos2::new(c.x + 4.0, c.y - 3.0),
                    Pos2::new(c.x, c.y + 4.0),
                ]
            };
            painter.add(Shape::convex_polygon(points, theme::ORDER_LABEL_TEXT, Stroke::NONE));
        }
    }
}

/// The way from the tip of an arrow pointing in `dir` to its end, one pixel long. Screen heights
/// grow downwards: the head and the shaft of an arrow pointing up lie below its tip.
fn arrow_back(dir: ArrowDir) -> Vec2 {
    match dir {
        ArrowDir::Up => Vec2::new(0.0, 1.0),
        ArrowDir::Down => Vec2::new(0.0, -1.0),
        ArrowDir::Left => Vec2::new(1.0, 0.0),
        ArrowDir::Right => Vec2::new(-1.0, 0.0),
    }
}

/// The corners of the head and of the shaft of an arrow pointing in `dir` with its tip at `tip`,
/// `scale` times as large as a fill's.
pub(super) fn arrow_parts(tip: Pos2, dir: ArrowDir, scale: f32) -> [Vec<Pos2>; 2] {
    let back = arrow_back(dir);
    let across = Vec2::new(back.y.abs(), back.x.abs());
    let (half, (w, len)) = (FILL_HEAD_HALF * scale, FILL_SHAFT);
    let (side, base) = (across * (w * scale / 2.0), tip + back * (FILL_HEAD_LEN * scale));
    let end = base + back * (len * scale);
    [
        vec![tip, base + across * half, base - across * half],
        vec![base - side, base + side, end + side, end - side],
    ]
}

/// The tip of an arrow pointing in `dir` at `at`: just off it, on the side the arrow comes from.
pub(super) fn arrow_tip(at: Pos2, dir: ArrowDir) -> Pos2 {
    at + arrow_back(dir) * FILL_GAP
}

/// The shapes of an arrow ([`arrow_parts`]) in `color`, framed in `halo` (the chart's background).
pub(super) fn arrow_shapes(tip: Pos2, (dir, scale): (ArrowDir, f32), color: Color32, halo: Color32) -> [Shape; 4] {
    let [head, shaft] = arrow_parts(tip, dir, scale);
    // The frame: the same shapes in the background with a stroke around them, the arrow over it.
    [
        Shape::convex_polygon(head.clone(), halo, Stroke::new(2.0_f32, halo)),
        Shape::convex_polygon(shaft.clone(), halo, Stroke::new(2.0_f32, halo)),
        Shape::convex_polygon(head, color, Stroke::NONE),
        Shape::convex_polygon(shaft, color, Stroke::NONE),
    ]
}

/// The way the arrow of a fill points: up for a buy (it sits below the price), down for a sell
/// (above it).
fn fill_dir(side: Side) -> ArrowDir {
    if side == Side::Buy {
        ArrowDir::Up
    } else {
        ArrowDir::Down
    }
}

/// Shapes of the arrow of a fill whose tip is at `tip`, in the side's colour, framed in `halo`.
fn fill_arrow(tip: Pos2, side: Side, halo: Color32) -> [Shape; 4] {
    arrow_shapes(tip, (fill_dir(side), 1.0), theme::side(Some(side)), halo)
}

/// The tip of the arrow of a fill at height `y` (its price): just below it for a buy, just above
/// it for a sell.
fn fill_tip(x: f32, y: f32, side: Side) -> Pos2 {
    arrow_tip(Pos2::new(x, y), fill_dir(side))
}

/// Draws the cost line `line` in `color` and `width` across the whole plot (with `on_plot`) at the
/// height `y_of` gives its price, solid for EC and 1dEC and `dashed` for ECT, unless the price lies
/// outside the plot's range `lo` to `hi`.
fn draw_cost_line(
    on_plot: &Painter,
    plot: Rect,
    line: &CostLine,
    (color, width, dashed): (Color32, f32, bool),
    y_of: &dyn Fn(f64) -> f32,
    (lo, hi): (f64, f64),
) {
    if line.edge(lo, hi).is_some() {
        return;
    }
    let (y, stroke) = (y_of(value(line.price)), Stroke::new(width, color));
    if dashed {
        on_plot.extend(Shape::dashed_line(
            &[Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)],
            stroke,
            8.0,
            5.0,
        ));
    } else {
        on_plot.hline(plot.x_range(), y, stroke);
    }
}

/// Where a label at `wanted` goes so that it does not cover any of `others`: right of one it
/// covers, or left of it when the plot has no room there, and so on past the next one it covers.
fn beside(wanted: Rect, others: &[Rect], plot: Rect) -> Rect {
    let mut r = wanted;
    for _ in 0..=others.len() {
        let Some(other) = others.iter().find(|o| o.intersects(r)) else {
            return r;
        };
        let right = other.right() + 6.0;
        let x = if right + r.width() <= plot.right() {
            right
        } else {
            (other.left() - 6.0 - r.width()).max(plot.left())
        };
        r = Rect::from_min_size(Pos2::new(x, r.top()), r.size());
    }
    r
}

/// Draws the label of the cost line `line` centred on the plot (beside the labels drawn at `others`
/// when it would cover them), its text in `color` in a box of the chart's background `bg` framed in
/// `color`: just below the line for a long position, just above it for a short one, kept inside the
/// plot ([`label_top`]). The label of a price outside the plot's range `lo` to `hi` sits at the
/// middle of the plot's top or bottom edge with a triangle pointing towards the price. Returns where
/// it was drawn.
fn draw_cost_label(
    painter: &Painter,
    plot: Rect,
    line: &CostLine,
    (color, bg): (Color32, Color32),
    y_of: &dyn Fn(f64) -> f32,
    (lo, hi): (f64, f64),
    others: &[Rect],
) -> Rect {
    let pad = Vec2::new(4.0, 2.0);
    let edge = line.edge(lo, hi);
    let galley = painter.layout_no_wrap(line.label.clone(), FontId::monospace(11.0), color);
    let arrow = if edge.is_some() { ORDER_ARROW_W } else { 0.0 };
    let size = galley.size() + 2.0 * pad + Vec2::new(arrow, 0.0);
    let left = (plot.center().x - size.x / 2.0).max(plot.left());
    let top = label_top(
        y_of(value(line.price)),
        size.y,
        line.label_side(),
        edge,
        plot.top(),
        plot.bottom(),
    );
    let r = beside(Rect::from_min_size(Pos2::new(left, top), size), others, plot);
    painter.rect(r, 2.0, bg, Stroke::new(1.0_f32, color), StrokeKind::Inside);
    painter.galley(r.min + pad + Vec2::new(arrow, 0.0), galley, color);
    if let Some(edge) = edge {
        let c = Pos2::new(r.left() + pad.x + 4.0, r.center().y);
        let points = match edge {
            Edge::Top => vec![
                Pos2::new(c.x, c.y - 4.0),
                Pos2::new(c.x + 4.0, c.y + 3.0),
                Pos2::new(c.x - 4.0, c.y + 3.0),
            ],
            Edge::Bottom => vec![
                Pos2::new(c.x - 4.0, c.y - 3.0),
                Pos2::new(c.x + 4.0, c.y - 3.0),
                Pos2::new(c.x, c.y + 4.0),
            ],
        };
        painter.add(Shape::convex_polygon(points, color, Stroke::NONE));
    }
    r
}

/// Moves `chart`'s viewport by what the pointer did over `plot` (its `response`) at `now_us`: a
/// drag with the left button pans through time and moves the prices up or down with the pointer,
/// the wheel (and a pinch) zooms around the pointer (around the plot's right edge with
/// `stick_right`), a horizontal scroll pans, and a double click goes back to `default_span` days
/// at the newest day's end and the prices back to the middle of the bars' range. The scroll over
/// the plot is taken, so nothing around it scrolls. What the host's objects `claim` is left alone:
/// the buttons' drag and double click, the wheel and a pinch.
fn navigate(
    chart: &mut ChartState,
    (default_span, stick_right): (f64, bool),
    ui: &Ui,
    response: &Response,
    plot: Rect,
    now_us: u64,
    claim: Claim,
) {
    let view = chart.viewport();
    let px_per_day = f64::from(plot.width()) / view.span;
    let mut next = view;
    if response.dragged_by(PointerButton::Primary) && !claim.pointer {
        let delta = response.drag_delta();
        next = next.pan_days(f64::from(delta.x) / px_per_day);
        chart.set_price_zoom(chart.price_zoom().panned(delta.y, plot.height()), now_us);
    }
    if response.contains_pointer() {
        let line = f64::from(ui.ctx().options(|o| o.input_options.line_scroll_speed).max(1.0));
        let (scroll, pinch) = ui.ctx().input_mut(|i| {
            let scroll = i.raw_scroll_delta;
            (i.raw_scroll_delta, i.smooth_scroll_delta) = (Vec2::ZERO, Vec2::ZERO);
            let pinch: f32 = i
                .events
                .iter()
                .filter_map(|e| if let Event::Zoom(f) = e { Some(*f) } else { None })
                .product();
            (scroll, pinch)
        });
        let notches = f64::from(scroll.y) / line;
        if !claim.wheel && (notches != 0.0 || (pinch != 1.0 && pinch > 0.0)) {
            let pointer = response
                .hover_pos()
                .map(|p| f64::from((p.x - plot.left()) / plot.width()));
            next = next.zoom_at(WHEEL_ZOOM.powf(-notches) / f64::from(pinch), pointer, stick_right);
        }
        if scroll.x != 0.0 && !claim.wheel {
            next = next.pan_days(f64::from(scroll.x) / px_per_day);
        }
    }
    if response.double_clicked() && !claim.pointer {
        next = ChartViewport::reset(default_span);
        chart.set_price_zoom(chart.price_zoom().unshifted(), now_us);
    }
    chart.set_viewport(next, now_us);
}

/// Zooms `chart`'s prices by what the pointer did on the price axis (its `response`): a vertical
/// drag with the left button ([`PriceZoom::dragged`], the half of the axis it started in deciding
/// which way), and a double click fits them to the bars again (no zoom, not moved up or down), at
/// `now_us`. The left button held on the axis keeps "stick right" waiting, as on the plot. Over
/// the axis the pointer is a vertical resize arrow.
fn zoom_prices(chart: &mut ChartState, ui: &Ui, response: &Response, now_us: u64) {
    if response.hovered() || response.dragged() {
        ui.ctx().set_cursor_icon(CursorIcon::ResizeVertical);
    }
    if response.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_down()) {
        chart.hold_viewport(now_us);
    }
    if response.dragged_by(PointerButton::Primary) {
        let upper = ui
            .input(|i| i.pointer.press_origin())
            .is_some_and(|p| p.y < response.rect.center().y);
        chart.set_price_zoom(chart.price_zoom().dragged(response.drag_delta().y, upper), now_us);
        ui.ctx().request_repaint();
    }
    if response.double_clicked() {
        chart.set_price_zoom(PriceZoom::default(), now_us);
    }
}

/// Where the bars sit on the plot.
struct Geometry<'a> {
    /// The plot
    plot: Rect,
    /// Where the shown days start on the plot: its left edge, or the end of the placeholder days
    /// when they reach into it
    data_left: f32,
    /// Horizontal centre of every loaded bar, also outside the plot; `None` for the warm-up
    /// days' bars
    bar_x: Vec<Option<f32>>,
    /// Index of the first shown bar
    first: usize,
    /// Width of one bar's slot
    slot: f32,
    /// Vertical position of a price
    y_of: &'a dyn Fn(f64) -> f32,
}

/// Where a segment lies across the plot.
struct Span {
    /// Left end of what is drawn: the left of the first bar's slot, or where the shown days
    /// start on the plot
    left: f32,
    /// Right end: the right of the last bar's slot
    right: f32,
    /// Length of the segment's fullest row
    max_len: f32,
    /// Whether the segment starts before the shown days on the plot (left of the plot, or on a
    /// warm-up day)
    cut: bool,
}

impl Geometry<'_> {
    /// Where segment `s` lies: from the left of its first bar's slot to the right of its last
    /// bar's. One that starts on a warm-up day has its width counted from where its first bar
    /// would be, one slot a bar before the first shown one. One that starts before the shown
    /// days on the plot ([`Geometry::data_left`]) is drawn from there, its rows as long as its
    /// whole width makes them. `None` for a segment that ends before the shown bars or lies
    /// outside the plot.
    fn span(&self, s: &Segment, width_pct: f32) -> Option<Span> {
        let right = (*self.bar_x.get(s.x2)?)? + self.slot / 2.0;
        let start = match self.bar_x.get(s.x1).copied().flatten() {
            Some(x) => x - self.slot / 2.0,
            None if s.x1 < self.first => {
                let anchor = self
                    .bar_x
                    .get(self.first)
                    .copied()
                    .flatten()
                    .map_or(self.data_left, |x| x - self.slot / 2.0);
                anchor - (self.first - s.x1) as f32 * self.slot
            }
            None => {
                return None;
            }
        };
        if right <= self.data_left.max(self.plot.left()) || start >= self.plot.right() {
            return None;
        }
        let width = right - start;
        let max_len = (width * width_pct).max(MIN_ROW_PX.min(width));
        let cut = start < self.data_left;
        Some(Span {
            left: if cut { self.data_left } else { start },
            right,
            max_len,
            cut,
        })
    }

    /// Shapes of the volume profile: those under the candles (backgrounds and rows) and those
    /// over them (the levels, and the mark of a segment that starts before the shown days). The
    /// developing segment is drawn paler, with dashed levels and no background, unless its
    /// trading day has `closed`; then it is drawn like a completed one.
    fn profile(
        &self,
        ind: &ChartIndicators,
        width_pct: f32,
        dark_mode: bool,
        closed: bool,
    ) -> (Vec<Shape>, Vec<Shape>) {
        let (mut under, mut over) = (Vec::new(), Vec::new());
        let completed = ind.profiles.segments.iter().map(|s| (s, false));
        for (s, developing) in completed.chain(ind.profiles.developing.iter().map(|s| (s, !closed))) {
            let (Some(rows), Some(span)) = (s.rows.as_ref(), self.span(s, width_pct)) else {
                continue;
            };
            let y = |ticks: f64| (self.y_of)(tick_value(ticks, ind.scale));
            let (left, right) = (span.left, span.right);
            let fade = |c: Color32| {
                if developing {
                    c.gamma_multiply(DEVELOPING_FADE)
                } else {
                    c
                }
            };
            if !developing {
                let top = rows.base + rows.row_vol.len() as f64 * rows.step;
                under.push(Shape::rect_filled(
                    Rect::from_min_max(Pos2::new(left, y(top)), Pos2::new(right, y(rows.base))),
                    0.0,
                    theme::VP_SEGMENT_BG,
                ));
            }
            under.push(Shape::rect_filled(
                Rect::from_min_max(Pos2::new(left, y(rows.vah)), Pos2::new(right, y(rows.val))),
                0.0,
                theme::VP_VA_BG,
            ));
            let fullest = rows.row_vol.iter().copied().fold(0.0, f64::max);
            for (r, v) in rows.row_vol.iter().enumerate() {
                let len = if fullest > 0.0 {
                    span.max_len * (v / fullest) as f32
                } else {
                    0.0
                };
                if len < MIN_ROW_LEN {
                    continue;
                }
                let color = if (rows.va_dn..=rows.va_up).contains(&r) {
                    theme::VP_ROW_VA
                } else {
                    theme::vp_row(dark_mode)
                };
                let (top, bottom) = (
                    y(rows.base + (r as f64 + 0.9) * rows.step),
                    y(rows.base + (r as f64 + 0.1) * rows.step),
                );
                under.push(Shape::rect_filled(
                    Rect::from_min_max(Pos2::new(left, top), Pos2::new((left + len).min(right), bottom)),
                    0.0,
                    fade(color),
                ));
            }
            for (level, width, color) in [
                (rows.poc, 1.5, theme::VP_POC),
                (rows.vah, 1.0_f32, theme::VP_LEVEL),
                (rows.val, 1.0, theme::VP_LEVEL),
            ] {
                let line = [Pos2::new(left, y(level)), Pos2::new(right, y(level))];
                if developing {
                    over.extend(Shape::dashed_line(&line, Stroke::new(width, color), 6.0, 3.0));
                } else {
                    over.push(Shape::line_segment(line, Stroke::new(width, color)));
                }
            }
            if span.cut {
                let (x, mid) = (left + 0.5, y(rows.poc));
                over.extend(Shape::dashed_line(
                    &[Pos2::new(x, mid - 4.0), Pos2::new(x, mid + 4.0)],
                    Stroke::new(1.0_f32, theme::VP_LEVEL),
                    2.0,
                    2.0,
                ));
            }
        }
        (under, over)
    }

    /// Triangles of the swing points among the bars before `end` that lie on the plot: pointing
    /// down above the high of a swing high, pointing up below the low of a swing low.
    fn pivots(&self, ind: &ChartIndicators, bars: &[BarItem], end: usize) -> Vec<Shape> {
        let mut out = Vec::new();
        for p in ind
            .profiles
            .pivots
            .iter()
            .filter(|p| p.index >= self.first && p.index < end)
        {
            let (Some(Some(x)), Some(b)) = (self.bar_x.get(p.index), bars.get(p.index)) else {
                continue;
            };
            if !self.plot.x_range().contains(*x) {
                continue;
            }
            if p.high {
                let tip = (self.y_of)(value(b.high)) - PIVOT_GAP;
                out.push(Shape::convex_polygon(
                    vec![
                        Pos2::new(x - 3.0, tip - 5.0),
                        Pos2::new(x + 3.0, tip - 5.0),
                        Pos2::new(*x, tip),
                    ],
                    theme::PIVOT_HIGH,
                    Stroke::NONE,
                ));
            }
            if p.low {
                let tip = (self.y_of)(value(b.low)) + PIVOT_GAP;
                out.push(Shape::convex_polygon(
                    vec![
                        Pos2::new(*x, tip),
                        Pos2::new(x + 3.0, tip + 5.0),
                        Pos2::new(x - 3.0, tip + 5.0),
                    ],
                    theme::PIVOT_LOW,
                    Stroke::NONE,
                ));
            }
        }
        out
    }
}

/// What the placeholder days in front of the shown ones say: `Loading…` while a larger window
/// waits for the viewport to settle, a load runs or a short load is tried again, `No earlier
/// data` once the bar store showed that it has no earlier bars (also while that is checked once
/// more); nothing after another failed load (the chart says above the bars that it keeps
/// trying) and without placeholder days.
pub(crate) fn placeholder_note(t: &Texts, chart: &ChartState) -> Option<&'static str> {
    // A load after failures, or before the bar store's depth is known, is still trying; the quiet
    // check of a known depth is not.
    let loading = matches!(chart.load, ChartLoad::Loading) && (chart.failures > 0 || chart.exhausted().is_none());
    let trying = loading || matches!(chart.load, ChartLoad::Failed(LoadFailure::Short { .. }));
    if chart.placeholder_days() == 0 {
        None
    } else if trying || chart.wants_more() {
        Some(t.chart_loading_more)
    } else if chart.exhausted().is_some() {
        Some(t.chart_no_earlier)
    } else {
        None
    }
}

/// Draws the chart area.
pub fn show(app: &mut TradingApp, ui: &mut Ui) {
    let t = app.t();
    let lang = app.lang;
    let now = now_us();
    app.chart_plot = None;
    let (rect, area) = ui.allocate_exact_size(ui.available_size(), Sense::hover());
    app.screenshots.chart_rect = Some(rect);
    // Plot area: room for the header above, prices on the right, times below.
    let plot = Rect::from_min_max(rect.min + Vec2::new(8.0, HEADER), rect.max - Vec2::new(64.0, 22.0));
    let usable = plot.width() >= 40.0 && plot.height() >= 40.0;
    let row2 = Rect::from_min_max(
        Pos2::new(rect.left() + 8.0, rect.top() + ROW2_TOP),
        Pos2::new(rect.right() - 8.0, rect.top() + ROW2_TOP + ROW2_HEIGHT),
    );
    let startup = ChartView::of(&app.cfg);
    let taken = controls(ui, row2, t, &mut app.chart, (&mut app.chart_view, &startup), now);
    // The plot senses clicks and drags but takes no keyboard focus, which would switch off the
    // arrow keys below.
    let response = usable.then(|| ui.interact(plot, ui.id().with("chart_plot"), Sense::CLICK | Sense::DRAG));
    let mut claim = Claim::default();
    if let Some(response) = &response {
        // The host's objects read the pointer first and keep from the viewport what they use.
        claim = chart_objects::interact(&mut app.chart_objects, ui, response, app.chart.symbol.as_deref());
        navigate(
            &mut app.chart,
            (f64::from(app.chart_view.days), app.chart_view.stick_right),
            ui,
            response,
            plot,
            now,
            claim,
        );
        if response.dragged() {
            if !claim.pointer {
                ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
            }
            ui.ctx().request_repaint();
        }
        // The left button held on the plot (a drag, also while the pointer rests) keeps "stick
        // right" waiting; a right click does not.
        if response.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_down()) {
            app.chart.hold_viewport(now);
        }
        // The price axis right of the plot zooms the prices; it takes no keyboard focus either.
        let price_axis = Rect::from_min_max(
            Pos2::new(plot.right() + 1.0, plot.top()),
            Pos2::new(rect.right(), plot.bottom()),
        );
        let axis_response = ui.interact(price_axis, ui.id().with("chart_price_axis"), Sense::CLICK | Sense::DRAG);
        zoom_prices(
            &mut app.chart,
            ui,
            &axis_response.on_hover_text_at_pointer(t.chart_price_zoom_hint),
            now,
        );
    }
    // "Stick right" moves the plot back to the newest bar and the prices back to the middle once
    // they stayed away, unmoved, long enough; no event announces when, so the window looks again
    // then.
    if app.chart_view.stick_right {
        match app.chart.stick_right_in(now) {
            Some(0) => app.chart.back_to_latest(now),
            Some(us) => ui.ctx().request_repaint_after(Duration::from_micros(us)),
            None => {}
        }
    }
    // Over the chart the arrow keys change the number of days (held keys repeat), unless a
    // widget takes the keyboard.
    if area.contains_pointer() && !ui.ctx().wants_keyboard_input() {
        let (more, fewer) = ui.ctx().input_mut(|i| {
            (
                i.count_and_consume_key(Modifiers::NONE, Key::ArrowLeft),
                i.count_and_consume_key(Modifiers::NONE, Key::ArrowRight),
            )
        });
        if more + fewer > 0 {
            let delta = i64::try_from(more).unwrap_or(i64::MAX) - i64::try_from(fewer).unwrap_or(i64::MAX);
            app.chart.set_viewport(app.chart.viewport().step(delta), now);
        }
    }
    let view = app.chart_view;
    let wanted = view.vp_enabled || view.tone_enabled;
    if wanted {
        app.chart.indicators(&view.vp, &view.tone);
    }
    let chart = &app.chart;
    let ind = if wanted {
        chart.computed_indicators(&view.vp, &view.tone)
    } else {
        None
    };
    let painter = ui.painter_at(rect);
    let visuals = ui.visuals();
    let (text_color, dark_mode, panel_fill) = (visuals.text_color(), visuals.dark_mode, visuals.panel_fill);
    let grid = Stroke::new(1.0_f32, visuals.widgets.noninteractive.bg_stroke.color);
    let small = FontId::monospace(11.0);

    let title_rect = painter.text(
        rect.min + Vec2::new(8.0, 4.0),
        Align2::LEFT_TOP,
        title(t, lang, chart, &app.instruments),
        FontId::proportional(14.0),
        text_color,
    );
    if let Some(hint) = days_loaded(t, chart) {
        painter.text(
            Pos2::new(title_rect.right() + 12.0, title_rect.center().y),
            Align2::LEFT_CENTER,
            hint,
            FontId::proportional(13.0),
            theme::HINT,
        );
    }

    // Last price and its change in the top-right corner, from the newest bar even while it forms.
    if let Some(latest) = chart.bars.last() {
        let reference = chart.prev_close.or_else(|| last_day_open(chart));
        let change = reference.and_then(|r| Change::of(latest.close, r));
        let color = match change.map(|c| c.direction()) {
            Some(std::cmp::Ordering::Greater) => theme::PRICE_UP,
            Some(std::cmp::Ordering::Less) => theme::PRICE_DOWN,
            _ => text_color,
        };
        let headline = match change {
            Some(c) => format!("{} CNY  {}", cna_price(latest.close), c.text()),
            None => format!("{} CNY", cna_price(latest.close)),
        };
        painter.text(
            Pos2::new(rect.right() - 8.0, rect.top() + 4.0),
            Align2::RIGHT_TOP,
            headline,
            FontId::monospace(14.0),
            color,
        );
    }

    let Some(response) = response else {
        return;
    };
    // The axis is the placeholder days and the shown days back to back; the plot shows the
    // viewport's part of it.
    let shown_days = chart.shown_days();
    let several = shown_days.len() > 1;
    let axis = chart.axis();
    let (from, to) = axis.window(chart.viewport());
    let px_per_minute = f64::from(plot.width()) / (to - from);
    let x_of = |pos: f64| plot.left() + ((pos - from) * px_per_minute) as f32;
    let on_x = |x: f32| x >= plot.left() - 0.5 && x <= plot.right() + 0.5;
    let on_plot = painter.with_clip_rect(plot);

    // Where each loaded bar sits on the axis (the warm-up days' bars nowhere), and the shown
    // days' bars that are drawn: the newest is left out while it is still forming.
    let first = chart.first_shown();
    let end = match chart.bars.last() {
        Some(newest) if !newest.is_final => chart.bars.len() - 1,
        _ => chart.bars.len(),
    };
    let centers: Vec<(usize, f64)> = (first..chart.bars.len())
        .filter_map(|i| axis.bar_center(chart.bars[i].bar_end_us).map(|p| (i, p)))
        .collect();
    let drawn = &centers[..centers.partition_point(|(i, _)| *i < end)];
    let visible = visible_bars(drawn, from, to, f64::from(BAR_MINUTES) / 2.0);

    // The placeholder days: a faint background with what is known about them.
    let data_left = match axis.placeholder() {
        Some((start, stop)) => {
            let (left, right) = (x_of(start).max(plot.left()), x_of(stop).min(plot.right()));
            if right > left {
                painter.rect_filled(
                    Rect::from_min_max(Pos2::new(left, plot.top()), Pos2::new(right, plot.bottom())),
                    0.0,
                    theme::PLACEHOLDER_BG,
                );
                if let Some(text) = placeholder_note(t, chart).filter(|_| !drawn.is_empty()) {
                    let galley = painter.layout_no_wrap(text.to_string(), FontId::proportional(13.0), theme::HINT);
                    if galley.size().x + 8.0 <= right - left {
                        let at = Pos2::new(
                            (left + right - galley.size().x) / 2.0,
                            plot.center().y - galley.size().y / 2.0,
                        );
                        painter.galley(at, galley, theme::HINT);
                    }
                }
            }
            x_of(stop).max(plot.left())
        }
        None => plot.left(),
    };

    for label in axis.labels(px_per_minute) {
        let x = x_of(label.pos);
        if !on_x(x) {
            continue;
        }
        painter.vline(x, plot.y_range(), grid);
        let align = match label.anchor {
            Anchor::Start => Align2::LEFT_TOP,
            Anchor::Middle => Align2::CENTER_TOP,
            Anchor::End => Align2::RIGHT_TOP,
        };
        painter.text(
            Pos2::new(x, plot.bottom() + 4.0),
            align,
            axis_text(lang, &label),
            small.clone(),
            theme::HINT,
        );
    }
    for x in axis
        .separators(px_per_minute)
        .into_iter()
        .map(x_of)
        .filter(|x| on_x(*x))
    {
        painter.vline(x, plot.y_range(), Stroke::new(1.0_f32, theme::DAY_LINE));
    }

    let note = message(t, chart, now);
    if drawn.is_empty() {
        let text = note.unwrap_or_else(|| t.chart_empty.to_string());
        painter.text(
            plot.center(),
            Align2::CENTER_CENTER,
            text,
            FontId::proportional(14.0),
            theme::HINT,
        );
        return;
    }
    let mut corner = plot.top() + 4.0;
    if let Some(text) = note {
        painter.text(
            Pos2::new(plot.left() + 4.0, corner),
            Align2::LEFT_TOP,
            text,
            FontId::proportional(13.0),
            theme::WARN,
        );
        corner += 18.0;
    }
    if view.vp_enabled && ind.is_some_and(|ind| ind.profiles.pivots.is_empty()) {
        painter.text(
            Pos2::new(plot.left() + 4.0, corner),
            Align2::LEFT_TOP,
            t.chart_vp_no_pivot,
            FontId::proportional(13.0),
            theme::HINT,
        );
    }
    if visible.is_empty() {
        return;
    }

    // Price range: the bars on the plot, and the previous close while the last day is on it,
    // padded, then zoomed around its middle, a tick per gridline at least.
    let last_day = shown_days
        .last()
        .and_then(|d| axis.day_extent(*d))
        .filter(|(start, stop)| *stop > from && *start < to);
    let prev_close = chart.prev_close.filter(|_| last_day.is_some());
    let scale = CNA_PRICE_SCALE;
    let (mut lo, mut hi) = visible.iter().fold((f64::MAX, f64::MIN), |(lo, hi), (i, _)| {
        (lo.min(value(chart.bars[*i].low)), hi.max(value(chart.bars[*i].high)))
    });
    if let Some(p) = prev_close {
        (lo, hi) = (lo.min(value(p)), hi.max(value(p)));
    }
    let pad = ((hi - lo) * 0.08).max(0.01);
    let tick = 10f64.powi(-i32::from(scale));
    let (lo, hi) = chart.price_zoom().range(lo - pad, hi + pad, GRID_LINES as f64 * tick);
    let y_of = |v: f64| plot.bottom() - ((v - lo) / (hi - lo)) as f32 * plot.height();
    // The objects of a host: those of the shown symbol, without the draft and the selection's
    // handles while a screenshot is taken.
    let shooting = app.screenshots.busy();
    let objects = chart_objects::shown(&app.chart_objects, chart.symbol.as_deref(), shooting);
    let object_frame = chart_objects::Frame {
        plot,
        axis: &axis,
        from,
        px_per_minute,
        y_of: &y_of,
    };

    for k in 0..=GRID_LINES {
        let v = lo + (hi - lo) * k as f64 / GRID_LINES as f64;
        let y = y_of(v);
        painter.hline(plot.x_range(), y, grid);
        painter.text(
            Pos2::new(plot.right() + 6.0, y),
            Align2::LEFT_CENTER,
            format!("{v:.prec$}", prec = usize::from(scale)),
            small.clone(),
            theme::HINT,
        );
    }

    // The volume profile's backgrounds and rows lie under the previous close and the candles,
    // its levels over them; all of it stays inside the plot.
    let slot = (px_per_minute * f64::from(BAR_MINUTES)) as f32;
    let mut bar_x: Vec<Option<f32>> = vec![None; chart.bars.len()];
    for &(i, pos) in &centers {
        bar_x[i] = Some(x_of(pos));
    }
    let geo = Geometry {
        plot,
        data_left,
        bar_x,
        first,
        slot,
        y_of: &y_of,
    };
    let profile = ind.filter(|_| view.vp_enabled);
    let closed = day_closed(&chart.bars);
    let (under, over) = profile.map_or_else(
        || (Vec::new(), Vec::new()),
        |ind| geo.profile(ind, view.vp_width, dark_mode, closed),
    );
    on_plot.extend(under);
    chart_objects::draw_layer(&on_plot, &object_frame, &objects, Layer::Background);

    // The previous close belongs to the last day, so its line spans that day only.
    if let (Some(p), Some((start, stop))) = (prev_close, last_day) {
        let (left, right) = (x_of(start).max(plot.left()), x_of(stop).min(plot.right()));
        let y = y_of(value(p));
        on_plot.add(Shape::dashed_line(
            &[Pos2::new(left, y), Pos2::new(right, y)],
            Stroke::new(1.0_f32, theme::HINT),
            4.0,
            4.0,
        ));
        on_plot.text(
            Pos2::new(right - 2.0, y - 2.0),
            Align2::RIGHT_BOTTOM,
            format!("{} {p}", t.chart_prev_close),
            small.clone(),
            theme::HINT,
        );
    }

    // Candles, as wide as most of a bar's slot, coloured by their volume tone when it is on.
    let half = (slot * 0.35).clamp(0.5, 7.0);
    for &(i, pos) in visible {
        let (b, x) = (&chart.bars[i], x_of(pos));
        let (high, low) = (y_of(value(b.high)), y_of(value(b.low)));
        let (top, bottom) = {
            let (a, c) = (y_of(value(b.open)), y_of(value(b.close)));
            (a.min(c), a.max(c).max(a.min(c) + 1.0))
        };
        let body = Rect::from_min_max(Pos2::new(x - half, top), Pos2::new(x + half, bottom));
        let tone = ind
            .filter(|_| view.tone_enabled)
            .and_then(|ind| ind.tones.get(i).copied().flatten());
        let color = theme::candle(rose(b), tone, dark_mode);
        on_plot.line_segment([Pos2::new(x, high), Pos2::new(x, low)], Stroke::new(1.0_f32, color));
        on_plot.rect_filled(body, 0.0, color);
    }
    on_plot.extend(over);
    if let Some(ind) = profile {
        on_plot.extend(geo.pivots(ind, &chart.bars, end));
    }
    // The fills of the shown symbol, over the candles and under the order and cost lines.
    if let Some(symbol) = &chart.symbol {
        for m in app.fills.of(symbol) {
            let Some(x) = axis.bar_center(m.bar_end_us).map(x_of).filter(|x| on_x(*x)) else {
                continue;
            };
            on_plot.extend(fill_arrow(
                fill_tip(x, y_of(value(m.price)), m.side),
                m.side,
                panel_fill,
            ));
        }
    }
    chart_objects::draw_layer(&on_plot, &object_frame, &objects, Layer::Foreground);
    // The EC, ECT and 1dEC lines lie under the order lines, so that a thin order line stays
    // visible across them, and their labels over them, so that an order line through a label
    // leaves its text readable.
    if let Some(symbol) = &chart.symbol {
        let positions = rows(
            &app.positions.snapshots,
            &app.positions.targets,
            &app.live,
            now,
            app.last_disconnect_us,
        );
        let orders = order_lines(app.orders.rows(false), symbol);
        let (cost, target) = cost_lines(&positions, &orders, symbol);
        let day = app.day_costs.line(symbol, now);
        let (ec, ect) = (theme::cost_line(dark_mode), theme::target_cost_line(dark_mode));
        let styled = [
            (cost.as_ref(), (ec, COST_LINE_WIDTH, false)),
            (target.as_ref(), (ect, COST_LINE_WIDTH, true)),
            (day, (ec, DAY_COST_LINE_WIDTH, false)),
        ];
        for (line, style) in styled {
            if let Some(line) = line {
                draw_cost_line(&on_plot, plot, line, style, &y_of, (lo, hi));
            }
        }
        draw_order_lines(&painter, &on_plot, plot, &orders, &y_of);
        if !app.chart_extra.is_empty() {
            let extra: Vec<&ExtraLine> = app.chart_extra.of(symbol).collect();
            draw_extra_lines(&painter, &on_plot, plot, &extra, &y_of);
        }
        let mut placed = Vec::new();
        for (line, (color, ..)) in styled {
            if let Some(line) = line {
                placed.push(draw_cost_label(
                    &painter,
                    plot,
                    line,
                    (color, panel_fill),
                    &y_of,
                    (lo, hi),
                    &placed,
                ));
            }
        }
    }

    chart_objects::draw_overlay(
        (&painter, &on_plot),
        &object_frame,
        &objects,
        app.chart_objects.selected().filter(|_| !shooting),
    );

    // The crosshair: a horizontal line at the pointer with its price on the price axis, and a
    // vertical line on the nearest bar on the plot with its time on the time axis; the bar's line
    // sits left of the controls, its segment below. A right click puts the price into the order
    // form, a double right click into the replace form.
    let scale = PlotScale { rect: plot, lo, hi };
    let mut to_form = None;
    if let Some(pos) = response
        .hover_pos()
        .filter(|p| plot.contains(*p) && !response.dragged())
    {
        ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
        let line = Stroke::new(1.0_f32, theme::HINT);
        painter.hline(plot.x_range(), pos.y, line);
        let price = scale.price_at(pos.y);
        if let Some(p) = price {
            let bounds = Rect::from_min_max(
                Pos2::new(plot.right(), plot.top()),
                Pos2::new(rect.right(), plot.bottom()),
            );
            boxed_label(
                &painter,
                Pos2::new(plot.right() + 2.0, pos.y),
                Align2::LEFT_CENTER,
                cna_price(p).to_string(),
                bounds,
            );
        }
        if response.secondary_clicked() && !claim.secondary {
            to_form = price.map(|p| (p, pos));
        }
        let near = SNAP_PX.max(slot);
        let nearest = visible
            .iter()
            .map(|&(i, p)| (i, x_of(p)))
            .min_by(|a, b| (a.1 - pos.x).abs().total_cmp(&(b.1 - pos.x).abs()))
            .filter(|(_, x)| (x - pos.x).abs() <= near && plot.x_range().contains(*x));
        if let Some((i, x)) = nearest {
            let b = &chart.bars[i];
            painter.vline(x, plot.y_range(), line);
            if let Some(local) = kunlun_client::utc_to_market_local(Market::CnA, b.bar_end_us) {
                let bounds = Rect::from_min_max(
                    Pos2::new(plot.left(), plot.bottom()),
                    Pos2::new(plot.right(), rect.bottom()),
                );
                boxed_label(
                    &painter,
                    Pos2::new(x, plot.bottom() + 2.0),
                    Align2::CENTER_TOP,
                    local.format(DATED).to_string(),
                    bounds,
                );
            }
            let mut line = bar_text(t, b, several);
            if let Some(tone) = ind
                .filter(|_| view.tone_enabled)
                .and_then(|ind| tone_text(t, ind, &chart.bars, view.tone.ma_len, i))
            {
                line.push_str("  ");
                line.push_str(&tone);
            }
            let left_of_controls = painter.with_clip_rect(Rect::from_min_max(
                rect.min,
                Pos2::new(taken.left() - 8.0, rect.bottom()),
            ));
            left_of_controls.text(
                Pos2::new(rect.left() + 8.0, rect.top() + ROW2_TOP + ROW2_HEIGHT / 2.0),
                Align2::LEFT_CENTER,
                line,
                small.clone(),
                text_color,
            );
            if let Some(segment) = profile.and_then(|ind| segment_line(t, ind, &chart.bars, i)) {
                painter.text(
                    rect.min + Vec2::new(8.0, ROW3_TOP),
                    Align2::LEFT_TOP,
                    segment,
                    small,
                    text_color,
                );
            }
        }
    }
    if let Some(cursor) = claim.cursor {
        ui.ctx().set_cursor_icon(cursor);
    }
    chart_objects::record(&mut app.chart_objects, chart.symbol.as_deref(), &object_frame, (lo, hi));
    app.chart_plot = Some(scale);
    if let Some((p, pos)) = to_form {
        let time = ui.input(|i| i.time);
        app.chart_right_click(time, (pos.x, pos.y), p);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{EN, ZH_CN};

    #[test]
    fn the_title_names_the_days_with_their_weekdays_and_one_day_once() {
        assert_eq!(dated_day(Lang::ZhCn, 20_261_109), "2026/11/9 (一)");
        assert_eq!(dated_day(Lang::En, 20_261_116), "2026/11/16 (Mon)");
        assert_eq!(dated_day(Lang::ZhCn, 20_261_399), "20261399", "no date");
        let book = InstrumentBook::default();
        // No day shown yet: the chart's day, once.
        let mut chart = ChartState::default();
        assert_eq!(title(&ZH_CN, Lang::ZhCn, &chart, &book), "5 分", "no symbol");
        chart.symbol = Some("601899".into());
        assert_eq!(title(&ZH_CN, Lang::ZhCn, &chart, &book), "601899 · 5 分", "no day");
        chart.day = 20_261_116;
        assert_eq!(
            title(&ZH_CN, Lang::ZhCn, &chart, &book),
            "601899 2026/11/16 (一) · 5 分"
        );
        assert_eq!(title(&EN, Lang::En, &chart, &book), "601899 2026/11/16 (Mon) · M5");
    }

    #[test]
    fn every_bar_period_has_its_code_in_english_and_its_length_in_chinese() {
        use BarPeriod::*;
        let all = [M1, M5, M15, M30, H1, H4, H8, D1, W1, MN1];
        let names = |t| all.map(|p| period_text(t, p));
        assert_eq!(
            names(&EN),
            ["M1", "M5", "M15", "M30", "H1", "H4", "H8", "D1", "W1", "MN1"]
        );
        assert_eq!(
            names(&ZH_CN),
            ["1 分", "5 分", "15 分", "30 分", "1 小时", "4 小时", "8 小时", "日线", "周线", "月线"]
        );
        assert_eq!(
            all.map(BarPeriod::minutes),
            [
                Some(1),
                Some(5),
                Some(15),
                Some(30),
                Some(60),
                Some(240),
                Some(480),
                Some(1_440),
                Some(10_080),
                None
            ]
        );
        // The chart's bars: M5, five minutes long.
        assert_eq!((BAR_PERIOD, BAR_MINUTES, period_text(&EN, BAR_PERIOD)), (M5, 5, "M5"));
    }

    #[test]
    fn a_buy_is_a_red_arrow_up_below_its_price_and_a_sell_a_blue_one_down_above_it() {
        let halo = Color32::WHITE;
        // The points of each shape, and its fill colour.
        let parts = |tip: Pos2, side: Side| -> Vec<(Vec<Pos2>, Color32)> {
            fill_arrow(tip, side, halo)
                .into_iter()
                .map(|s| match s {
                    Shape::Path(p) => (p.points, p.fill),
                    other => panic!("{other:?}"),
                })
                .collect()
        };
        let price_y = 100.0;
        let buy = fill_tip(50.0, price_y, Side::Buy);
        assert_eq!(buy, Pos2::new(50.0, price_y + FILL_GAP), "just below the price");
        let up = parts(buy, Side::Buy);
        assert_eq!(
            up.iter().map(|(_, c)| *c).collect::<Vec<_>>(),
            [halo, halo, theme::BUY, theme::BUY],
            "framed, then the arrow"
        );
        assert_eq!(up[2].0[0], buy, "the head's tip");
        assert!(
            up.iter().flat_map(|(p, _)| p).all(|p| p.y >= buy.y),
            "pointing up from below"
        );
        assert_eq!(
            up.iter().flat_map(|(p, _)| p).map(|p| p.y).fold(f32::MIN, f32::max),
            buy.y + FILL_HEAD_LEN + FILL_SHAFT.1
        );

        let sell = fill_tip(50.0, price_y, Side::Sell);
        assert_eq!(sell, Pos2::new(50.0, price_y - FILL_GAP), "just above the price");
        let down = parts(sell, Side::Sell);
        assert_eq!(down[3].1, theme::SELL);
        assert!(
            down.iter().flat_map(|(p, _)| p).all(|p| p.y <= sell.y),
            "pointing down from above"
        );
        assert_eq!(
            down.iter().flat_map(|(p, _)| p).map(|p| p.y).fold(f32::MAX, f32::min),
            sell.y - FILL_HEAD_LEN - FILL_SHAFT.1
        );
    }

    #[test]
    fn an_arrow_points_each_way_from_the_side_it_comes_from_and_grows_with_its_scale() {
        let at = Pos2::new(50.0, 100.0);
        let length = FILL_HEAD_LEN + FILL_SHAFT.1;
        for (dir, tip, end) in [
            (ArrowDir::Up, Pos2::new(50.0, 102.0), Pos2::new(50.0, 102.0 + length)),
            (ArrowDir::Down, Pos2::new(50.0, 98.0), Pos2::new(50.0, 98.0 - length)),
            (ArrowDir::Left, Pos2::new(52.0, 100.0), Pos2::new(52.0 + length, 100.0)),
            (ArrowDir::Right, Pos2::new(48.0, 100.0), Pos2::new(48.0 - length, 100.0)),
        ] {
            assert_eq!(arrow_tip(at, dir), tip, "{dir:?}");
            let [head, shaft] = arrow_parts(tip, dir, 1.0);
            assert_eq!(head[0], tip, "{dir:?}");
            assert_eq!(
                shaft[2] + (shaft[3] - shaft[2]) / 2.0,
                end,
                "{dir:?}: the end of the shaft"
            );
            // The head is as wide whichever way it points, and twice as wide at twice the size.
            assert_eq!((head[1] - head[2]).length(), 2.0 * FILL_HEAD_HALF);
            let [large, _] = arrow_parts(tip, dir, 2.0);
            assert_eq!((large[1] - large[2]).length(), 4.0 * FILL_HEAD_HALF);
        }
    }
}
