//! The chart's 5-minute bars: the last trading days of the subscribed A-share symbol, and the
//! part of them the plot shows.
//!
//! [`ChartState::follow`] points the chart at a symbol and a trading day and returns the load
//! to run ([`LoadRequest`], read with the SDK's `bars_all`, the forming bar included).
//!
//! **Viewport** ([`ChartViewport`]): the plot shows `span` trading days ending `offset` trading
//! days before the viewport's anchor, both in days and parts of a day. The anchor is the end of
//! the newest bar (the forming one included) with room for `pad` more bars after it
//! ([`DEFAULT_PAD_BARS`] unless configured, [`ChartState::with_pad`]); without a bar on the axis it
//! is the end of the newest day (the chart's day). So with `offset` 0 the plot follows the newest
//! bar with that room right of it, during the session and after the close alike, also onto the
//! next trading day. With a larger offset the offset grows by as much as the newest bar moves on
//! the axis, so the plot stays on the same times. The span lies from [`MIN_SPAN`] (about an hour
//! of trading) to [`MAX_CHART_DAYS`], and the plot never reaches further back than
//! [`MAX_CHART_DAYS`] days before the newest day's end. The viewport's span stays when the chart
//! follows another symbol; its offset goes back to 0. The viewport alone changes nothing of the
//! bars or of what is computed from them.
//!
//! **Stick right** ([`ChartState::stick_right_in`]): while the window keeps the plot at the right
//! edge, a viewport moved back from the newest day's end goes back there, its span kept, once it
//! has neither moved (prices moved up or down included) nor been held by the pointer for
//! [`STICK_RIGHT_US`] ([`ChartState::back_to_latest`]). Prices moved up or down go back to the
//! middle of the bars' range with it, their zoom kept, only when the viewport was more than
//! [`STICK_RIGHT_UNSHIFT_SHARE`] of its span back; otherwise, and without a move back at all, they
//! stay where the pointer put them.
//!
//! **Loading follows the viewport**: a load reads `days` trading days after `warmup` warm-up
//! days, `days` being the days the viewport reaches back from the newest day's end
//! ([`ChartState::needed_days`]) with a margin ([`window_days`]), so small
//! pans and zooms load nothing. A viewport that reaches beyond them loads a larger window once
//! it stayed unchanged for [`WINDOW_DEBOUNCE_US`] ([`ChartState::extend`]); a smaller one keeps
//! what is loaded. A window of one day without warm-up reads that day from the first session's
//! start to the last session's end in Shanghai time. A larger one reads from 09:30 of the
//! trading weekday `days + warmup - 1 + holiday_slack(days + warmup)` before the day to 15:00 of
//! the day, in pages as large as the gateway allows, as many as the weekdays need
//! ([`LoadRequest::max_pages`]): the client knows weekends but no holidays, so a week of
//! weekdays and a tenth of the window more are read. A successful load keeps the bars of the
//! last `warmup + days` Shanghai dates that have bars.
//!
//! **Short loads and no earlier data**: a complete load with fewer dates than `days + warmup` is
//! short. Its bars are merged and drawn either way; what it means depends on whether a load of
//! the symbol had enough dates before:
//!
//! - **Not yet** (the symbol was just subscribed, or has only a few days of history): the bar
//!   store may still be filling the history (the quote service fetches it after the first
//!   subscription), so the load counts as failed ([`LoadFailure::Short`]) and is tried again with
//!   the backoff below. A short load with more dates than the previous one starts the backoff
//!   again from its first delay; one with the same dates after a wait as long as the retry
//!   interval shows that the bar store has no earlier bars, and counts as a success.
//! - **Already** (the history is in): the load reached the bar store's depth (the viewport asks
//!   for more days than it keeps). It counts as a success at once, the bar store has no earlier
//!   bars, and the same window is loaded once more, quietly, one retry interval later in case the
//!   history was still growing: the same dates end it, more dates are taken and checked once more
//!   the same way, enough dates make it a plain success.
//!
//! While the bar store is known to have no earlier bars ([`ChartState::exhausted`]), and while short
//! loads are tried again, a viewport reaching further back loads no larger window. Another symbol
//! forgets all of it, a move to another trading day all but that the history is in; a load cut
//! off at its page limit is not short.
//!
//! **Shown days, warm-up days and placeholder days**: the shown days are every date that has
//! bars, together with the chart's day when it is a trading weekday, except the `warmup` oldest
//! ([`ChartState::shown_days`]); with fewer than `days + warmup` dates the warm-up days only take
//! the dates beyond `days`, and with no more than `days` every date is shown. Warm-up days'
//! bars are there for computations that need bars in front of the first shown one (a moving
//! average of volumes, [`warmup_days`]) and are not drawn ([`ChartState::first_shown`]).
//! Weekends and holidays have no bars, so they take no room. The days the viewport reaches
//! beyond the shown ones are placeholder days in front of them
//! ([`ChartState::placeholder_days`]), not loaded yet or not in the bar store.
//!
//! Values pushed for the symbol update the bar they belong to or add the next one. A value of
//! another trading day moves the chart to that day and loads its window, so the chart shows the
//! day of the latest value: the previous trading day before the open and on days without
//! trading, the current day once its first bar exists. The bars stay (the previous days are
//! still on the axis) while the load of the moved window runs.
//!
//! **Loads that do not succeed are tried again**: after a failed load (the bar store
//! unavailable, the link down, rate limited, an error, a short load) the same window is loaded
//! again until a
//! load succeeds, with an exponential backoff ([`ChartState::retry_delay_us`]): 1 s after the
//! first failure in a row, 1.3 times as long after each further one (1, 1.3, 1.69, 2.197 … s), at
//! most the retry interval (`KUNLUN_GUI_BARS_RETRY_S`, 60 s by default) and that long from then
//! on. A success, another symbol and a move to another trading day start again from 1 s. The time
//! left is shown ([`ChartState::retry_in`]). After a successful load, a pushed value that leaves
//! bars of the chart's day missing before it (since the previous bar, or since the session start
//! when there is none; earlier days are not looked at) schedules another load, no sooner than one
//! retry interval after the last load started. A load already due starts when the window looks
//! ([`ChartState::due`]).
//!
//! **Pushed values and loads merge**: pushed values are drawn at once, also while a load runs,
//! and the bars shown stay while the same window is loaded again. A successful load replaces
//! them with the loaded bars, then adds the values pushed since the last successful load: those
//! pushed while this load ran win over the loaded ones, older ones only fill bars the load
//! does not have or complete a loaded forming bar; one bar per end time, a complete bar is never
//! replaced by a forming one. A failed load keeps what is shown, so a day the bar store cannot
//! provide still builds up from the subscription on.
//!
//! The chart's revision (`ChartState::rev`) grows on every change of the bars or of the shown
//! days, so a result computed from them can be kept until it changes.
//!
//! **Indicators** ([`ChartState::indicators`]): the volume profile anchored on swing points
//! ([`crate::model::volume_profile`]) and the volume tone of each bar
//! ([`crate::model::volume_tone`]), computed over every loaded bar, warm-up days included, so the
//! first shown bar already has its volume average and a swing point near it can be known. They
//! are kept until the revision or a setting changes and are then computed again in full; only a
//! final bar has a tone.
//!
//! **Closed day** ([`day_closed`]): the newest bar's trading day has closed once that bar is
//! final and ends at the end of the day's last session (15:00); so it stays overnight, at the
//! weekend and on holidays, until the next trading day's first bar comes. The window then draws
//! the developing segment of the volume profile like a completed one.
//!
//! [`TradingAxis`] maps the bar times of one day onto the horizontal axis: the trading sessions
//! of the market parameters (09:30–11:30 and 13:00–15:00) back to back, so the midday break
//! takes no room and the axis runs over trading time only. [`DaysAxis`] puts the shown days back
//! to back in the same way: nights, weekends and holidays take no room either.

use chrono::{Datelike, NaiveDate, NaiveDateTime, NaiveTime, Timelike};
use kunlun_client::common::data_query::BARS_MAX_LIMIT;
use kunlun_client::common::market::{MarketParams, SessionKind};
use kunlun_client::{
    market_local_to_utc, utc_to_market_local, BarItem, BarsCollection, BarsEnd, BarsRequest, ClientError, Market,
    MarketData, Price,
};
use kunlun_common::calc::backoff::backoff_ms_value;

use crate::model::price_zoom::PriceZoom;
use crate::model::volume_profile::{self, confirmable, vp_bars, Profiles, VpParams};
use crate::model::volume_tone::{self, Tone, ToneParams};

/// Bars a page holds at least when the pages of a load are counted (the gateway serves up to
/// 927 5-minute bars a page).
pub const PAGE_BARS: usize = 900;

/// Length of a chart's bars, named as trading platforms name it: `M1` to `M30` minutes, `H1` to
/// `H8` hours, `D1` a day, `W1` a week, `MN1` a month. The chart shows [`BAR_PERIOD`] only; the
/// others name what a choice of period would offer.
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BarPeriod {
    M1,
    M5,
    M15,
    M30,
    H1,
    H4,
    H8,
    D1,
    W1,
    MN1,
}

impl BarPeriod {
    /// Length in minutes of a period of fixed length (a day as 1,440 minutes, a week as seven
    /// days); `None` for a month.
    pub const fn minutes(self) -> Option<u32> {
        match self {
            Self::M1 => Some(1),
            Self::M5 => Some(5),
            Self::M15 => Some(15),
            Self::M30 => Some(30),
            Self::H1 => Some(60),
            Self::H4 => Some(240),
            Self::H8 => Some(480),
            Self::D1 => Some(1_440),
            Self::W1 => Some(10_080),
            Self::MN1 => None,
        }
    }
}

/// Bar period of the chart.
pub const BAR_PERIOD: BarPeriod = BarPeriod::M5;

/// Bar period of the chart in minutes ([`BAR_PERIOD`]).
pub const BAR_MINUTES: u32 = match BAR_PERIOD.minutes() {
    Some(m) => m,
    None => panic!("the chart's bars have a fixed length"),
};

/// 5-minute bars of one A-share trading day (240 trading minutes).
pub const BARS_PER_DAY: usize = 48;

/// Trading days the chart shows unless configured.
pub const DEFAULT_CHART_DAYS: u8 = 5;

/// Most trading days the chart reaches back (about one trading year).
pub const MAX_CHART_DAYS: u8 = 250;

/// Fewest trading days across the plot: a quarter of a day, about an hour of trading.
pub const MIN_SPAN: f64 = 0.25;

/// Delay before the load is tried again after the first failure in a row, in milliseconds.
pub const RETRY_FIRST_MS: u64 = 1_000;

/// Growth of that delay from one failure in a row to the next, per thousand: 1.3 times.
pub const RETRY_GROWTH_PERMILLE: u32 = 1_300;

/// Bars of room the plot keeps right of the newest bar unless configured.
pub const DEFAULT_PAD_BARS: u8 = 12;

/// Most bars of room right of the newest bar.
pub const MAX_PAD_BARS: u8 = 100;

/// How long the viewport has to stay unchanged before a larger window is loaded for it, so a
/// drag, a turned wheel, a held key or a dragged number loads once.
pub const WINDOW_DEBOUNCE_US: u64 = 400_000;

/// How long a viewport moved back from the newest day's end stays there, unmoved and not held by
/// the pointer, before "stick right" moves it back.
pub const STICK_RIGHT_US: u64 = 3_000_000;

/// Share of its span a viewport must lie back from the newest day's end for "stick right" to move
/// prices moved up or down back to the middle as well ([`ChartState::back_to_latest`]); a viewport
/// moved back no further goes back alone, so a drag meant up or down keeps its prices.
pub const STICK_RIGHT_UNSHIFT_SHARE: f64 = 0.05;

/// An offset of the viewport smaller than this many days is the newest end itself.
const OFFSET_EPS: f64 = 1e-6;

/// The part of the chart's axis the plot shows, in trading days: from `offset + span` to
/// `offset` days back from the viewport's anchor (the newest bar's end and the room after it, see
/// the module documentation). With `offset` 0 the plot's right edge is the anchor.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChartViewport {
    /// Trading days across the plot, [`MIN_SPAN`] to [`MAX_CHART_DAYS`]
    pub span: f64,
    /// Trading days from the plot's right edge back to the anchor, at least 0; `offset + span`
    /// is at most [`MAX_CHART_DAYS`]
    pub offset: f64,
}

impl ChartViewport {
    /// `span` days up to the anchor (offset 0), inside the limits.
    pub fn reset(span: f64) -> Self {
        Self { span, offset: 0.0 }.clamp()
    }

    /// The same view inside its limits: the span from [`MIN_SPAN`] to [`MAX_CHART_DAYS`], the
    /// offset from 0 to what keeps `offset + span` within [`MAX_CHART_DAYS`]. A value that is
    /// not a number becomes [`DEFAULT_CHART_DAYS`] days, or offset 0.
    pub fn clamp(self) -> Self {
        let max = f64::from(MAX_CHART_DAYS);
        let span = if self.span.is_nan() {
            f64::from(DEFAULT_CHART_DAYS)
        } else {
            self.span.clamp(MIN_SPAN, max)
        };
        let offset = if self.offset.is_nan() {
            0.0
        } else {
            self.offset.clamp(0.0, max - span)
        };
        Self {
            span,
            offset: if offset < OFFSET_EPS { 0.0 } else { offset },
        }
    }

    /// The view moved `delta` days back in time (forward for a negative `delta`), inside the
    /// limits.
    pub fn pan_days(self, delta: f64) -> Self {
        Self {
            offset: self.offset + delta,
            ..self
        }
        .clamp()
    }

    /// The view with `factor` times its days (fewer for a factor below 1), the time at `anchor`
    /// (0 the plot's left edge, 1 its right edge) staying where it is unless a limit stops it.
    /// A factor that is not a positive number changes nothing.
    pub fn zoom(self, factor: f64, anchor: f64) -> Self {
        if !factor.is_finite() || factor <= 0.0 {
            return self;
        }
        let right = 1.0 - if anchor.is_nan() { 1.0 } else { anchor.clamp(0.0, 1.0) };
        let at = self.offset + self.span * right;
        let span = (self.span * factor).clamp(MIN_SPAN, f64::from(MAX_CHART_DAYS));
        Self {
            span,
            offset: at - span * right,
        }
        .clamp()
    }

    /// The view zoomed by `factor` from the wheel or a pinch with the pointer at `pointer` (0 the
    /// plot's left edge, 1 its right edge): around the pointer, or around the plot's right edge
    /// with `keep_right` ("stick right") or without a pointer, so that a plot at the newest bar
    /// stays there and only its left edge moves.
    pub fn zoom_at(self, factor: f64, pointer: Option<f64>, keep_right: bool) -> Self {
        let anchor = if keep_right { 1.0 } else { pointer.unwrap_or(1.0) };
        self.zoom(factor, anchor)
    }

    /// The view with `span` days, its right edge kept.
    pub fn set_span(self, span: f64) -> Self {
        Self { span, ..self }.clamp()
    }

    /// The view `delta` whole days wider (narrower for a negative `delta`), its right edge kept:
    /// the span plus `delta`, rounded to whole days from 1 to [`MAX_CHART_DAYS`]. A step never
    /// goes the other way, so a span below one day grows to one day and does not shrink.
    pub fn step(self, delta: i64) -> Self {
        let target = (self.span + delta as f64).round().clamp(1.0, f64::from(MAX_CHART_DAYS));
        let backwards = (delta < 0 && target > self.span) || (delta > 0 && target < self.span);
        self.set_span(if backwards { self.span } else { target })
    }

    /// The view at the anchor, its span kept.
    pub fn latest(self) -> Self {
        Self { offset: 0.0, ..self }
    }

    /// The number of days across the plot: the span rounded, 1 to [`MAX_CHART_DAYS`].
    #[cfg(test)]
    pub fn days(self) -> u8 {
        self.span.round().clamp(1.0, f64::from(MAX_CHART_DAYS)) as u8
    }

    /// Trading days the view reaches back from its anchor: `offset + span` rounded up, 1 to
    /// [`MAX_CHART_DAYS`].
    pub fn needed_days(self) -> u8 {
        self.reach(0.0)
    }

    /// Trading days the view reaches back from the newest day's end when its anchor lies `lag`
    /// days before that end (after it for a negative `lag`): `offset + span + lag` rounded up, 1
    /// to [`MAX_CHART_DAYS`].
    pub fn reach(self, lag: f64) -> u8 {
        let days = self.offset + self.span + if lag.is_finite() { lag } else { 0.0 };
        (days - 1e-9).ceil().clamp(1.0, f64::from(MAX_CHART_DAYS)) as u8
    }
}

/// Trading days loaded for a viewport that reaches `needed` days back: those and a fifth more,
/// at least two days more, so small pans and zooms need no load; at most [`MAX_CHART_DAYS`].
pub fn window_days(needed: u8) -> u8 {
    let needed = u16::from(needed.max(1));
    let margin = needed.div_ceil(5).max(2);
    u8::try_from((needed + margin).min(u16::from(MAX_CHART_DAYS))).unwrap_or(MAX_CHART_DAYS)
}

/// Weekdays read in front of a window of several days for holidays (a week-long holiday has
/// five); a tenth of the window more is read besides ([`holiday_slack`]).
pub const HOLIDAY_SLACK_WEEKDAYS: u32 = 5;

/// Weekdays read in front of a window of `window` trading days for holidays:
/// [`HOLIDAY_SLACK_WEEKDAYS`] and a tenth of the window (A-share holidays take about 20 weekdays
/// a year, clustered).
pub fn holiday_slack(window: u32) -> u32 {
    HOLIDAY_SLACK_WEEKDAYS + window / 10
}

/// Width in pixels a day needs on an axis of several days for its session times to be labelled
/// besides its date (`10/28 (Wed)` takes about 80 px before the first time label).
pub const MIN_DAY_PX_FOR_TIMES: f64 = 480.0;

/// Time between two loads that run on their own, unless configured (60 s).
pub const DEFAULT_RETRY_US: u64 = 60_000_000;

/// `YYYYMMDD` of a date (0 before year 0).
pub fn day_number(date: NaiveDate) -> u32 {
    u32::try_from(date.year()).map_or(0, |y| y * 10_000 + date.month() * 100 + date.day())
}

/// The date of a `YYYYMMDD` number.
pub fn day_date(day: u32) -> Option<NaiveDate> {
    NaiveDate::from_ymd_opt(i32::try_from(day / 10_000).ok()?, (day / 100) % 100, day % 100)
}

/// `YYYY-MM-DD` of a `YYYYMMDD` number.
pub fn day_text(day: u32) -> String {
    day_date(day).map_or_else(|| day.to_string(), |d| d.format("%Y-%m-%d").to_string())
}

/// `M/D` of a `YYYYMMDD` number, without leading zeros (`11/2`).
fn month_day(day: u32) -> String {
    format!("{}/{}", (day / 100) % 100, day % 100)
}

/// Weekday of a `YYYYMMDD` number, 0 for Monday to 6 for Sunday; `None` for an invalid day.
pub fn weekday_index(day: u32) -> Option<usize> {
    day_date(day).map(|d| d.weekday().num_days_from_monday() as usize)
}

/// The Shanghai calendar day of `now_us` as `YYYYMMDD`.
pub fn cna_today(now_us: u64) -> u32 {
    utc_to_market_local(Market::CnA, i64::try_from(now_us).unwrap_or(i64::MAX)).map_or(0, |t| day_number(t.date()))
}

/// The Shanghai date (`YYYYMMDD`) of the bar ending at `bar_end_us`; 0 when the time cannot be
/// converted.
pub fn bar_day(bar_end_us: i64) -> u32 {
    utc_to_market_local(Market::CnA, bar_end_us).map_or(0, |t| day_number(t.date()))
}

/// Whether the trading day of the newest of `bars` (ascending end times) has closed: that bar
/// is final and ends at the end of its day's last session (15:00 Shanghai time for A-shares).
/// Only a later bar ends it, so this holds overnight and on days without trading, until the next
/// trading day's first bar comes; `false` without bars.
pub fn day_closed(bars: &[BarItem]) -> bool {
    let Some(newest) = bars.last() else {
        return false;
    };
    newest.is_final
        && TradingAxis::cna()
            .day_range(bar_day(newest.bar_end_us))
            .is_some_and(|(_, close)| newest.bar_end_us >= close)
}

/// Whether `day` (`YYYYMMDD`) is an A-share trading weekday (holidays are not known).
fn trading_weekday(day: u32) -> bool {
    day_date(day).is_some_and(|d| MarketParams::cna_default().is_trading_weekday(d))
}

/// The A-share trading weekday `n` trading weekdays before `day` (`YYYYMMDD`), weekends skipped
/// (holidays are not known); `day` itself for 0, `None` for an invalid day.
pub fn weekdays_back(day: u32, n: u32) -> Option<u32> {
    let params = MarketParams::cna_default();
    let mut date = day_date(day)?;
    let (mut left, mut steps) = (n, 0u64);
    while left > 0 {
        date = date.pred_opt()?;
        if params.is_trading_weekday(date) {
            left -= 1;
        }
        // Every week has a trading weekday unless the market parameters name none.
        steps += 1;
        if steps > (u64::from(n) + 1) * 7 {
            return None;
        }
    }
    Some(day_number(date))
}

/// Warm-up days a moving average of `ma_len` volumes needs in front of the first shown bar: the
/// trading days its `ma_len - 1` earlier bars take, at least two.
pub fn warmup_days(ma_len: usize) -> u8 {
    u8::try_from(ma_len.saturating_sub(1).div_ceil(BARS_PER_DAY).max(2)).unwrap_or(u8::MAX)
}

/// A load to run: the bars of `symbol` up to trading day `day` for `days` shown days after
/// `warmup` warm-up days.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadRequest {
    /// Symbol
    pub symbol: String,
    /// Trading day, `YYYYMMDD`: the last day of the load
    pub day: u32,
    /// Trading days shown (at least 1)
    pub days: u8,
    /// Trading days loaded in front of the shown ones and not drawn
    pub warmup: u8,
}

impl LoadRequest {
    /// Trading days of the window, warm-up included (at least 1).
    fn window(&self) -> u32 {
        u32::from(self.days.max(1)) + u32::from(self.warmup)
    }

    /// Weekdays the request covers, `day` included: 1 for one day without warm-up, otherwise the
    /// window and its [`holiday_slack`].
    pub fn weekdays(&self) -> u32 {
        match self.window() {
            1 => 1,
            w => w + holiday_slack(w),
        }
    }

    /// Pages the load may read: enough for 48 bars on every weekday it covers at [`PAGE_BARS`]
    /// a page, and one more. Pages are read oldest first, so a limit too small would cut off the
    /// newest bars.
    pub fn max_pages(&self) -> usize {
        (self.weekdays() as usize * BARS_PER_DAY).div_ceil(PAGE_BARS) + 1
    }

    /// The SDK request, forming bar included; `None` for an invalid day. One day without
    /// warm-up: the day's sessions. More: from 09:30 of the trading weekday
    /// `days + warmup - 1 + holiday_slack(days + warmup)` before `day` to 15:00 of `day`, pages
    /// as large as the gateway allows.
    pub fn bars_request(&self) -> Option<BarsRequest> {
        let axis = TradingAxis::cna();
        let (_, to) = axis.day_range(self.day)?;
        let window = self.window();
        if window <= 1 {
            let (from, _) = axis.day_range(self.day)?;
            return Some(BarsRequest::cna_5m(self.symbol.clone(), from, to).with_forming(true));
        }
        let (from, _) = axis.day_range(weekdays_back(self.day, self.weekdays() - 1)?)?;
        Some(
            BarsRequest::cna_5m(self.symbol.clone(), from, to)
                .with_forming(true)
                .with_limit(BARS_MAX_LIMIT),
        )
    }
}

/// Why a load gave no bars.
#[derive(Debug, Clone)]
pub enum LoadFailure {
    /// A page was not `ok`: `BarsResult` code and the reject code (0 when none)
    Result {
        /// `BarsResult` code
        result: u8,
        /// Reject code, 0 when the request was answered
        reject_code: u16,
    },
    /// The request could not be made or the connection ended
    Error(ClientError),
    /// The load was complete but had bars on fewer dates than the window asks for; its bars are
    /// drawn
    Short {
        /// Dates that have bars
        dates: usize,
        /// Dates the window asks for (its days and warm-up days)
        window: usize,
    },
}

impl LoadFailure {
    /// The failure in the words of the system log: `result=4 reject=4004`, or the error's text
    /// (`err="connection closed"`).
    pub fn log_text(&self) -> String {
        match self {
            LoadFailure::Result { result, reject_code } => format!("result={result} reject={reject_code}"),
            LoadFailure::Error(e) => format!("err=\"{e}\""),
            LoadFailure::Short { dates, window } => format!("short dates={dates} window={window}"),
        }
    }
}

/// What a finished load makes of the chart's load.
enum Outcome {
    /// The load succeeded; with `check`, the same window is loaded once more one retry interval
    /// later
    Ready {
        /// Whether to load the window once more
        check: bool,
    },
    /// The load is to be tried again
    Failed(LoadFailure),
}

/// Where the chart's load stands.
#[derive(Debug, Clone, Default)]
pub enum ChartLoad {
    /// No symbol
    #[default]
    Idle,
    /// Reading the window's bars
    Loading,
    /// The window's bars are in
    Ready,
    /// The window's bars could not be read; pushed values still add bars
    Failed(LoadFailure),
}

/// Indicators of the loaded bars, with the price scale their ticks are in.
#[derive(Debug, Clone, PartialEq)]
pub struct ChartIndicators {
    /// Scale of the profile's ticks (the largest price scale of the bars)
    pub scale: u8,
    /// Swing points and segments of every loaded bar, warm-up days included
    pub profiles: Profiles,
    /// One per loaded bar; `None` for a bar that is not final
    pub tones: Vec<Option<Tone>>,
}

impl ChartIndicators {
    /// Indicators of `bars` for `vp` and `tone`; `None` without bars or when a price cannot be
    /// brought to the bars' largest scale. The newest bar confirms no swing point while it is
    /// still forming.
    pub fn of(bars: &[BarItem], vp: &VpParams, tone: &ToneParams) -> Option<Self> {
        if bars.is_empty() {
            return None;
        }
        let (scale, ticks) = vp_bars(bars)?;
        let profiles = volume_profile::compute(&ticks, confirmable(bars), vp);
        let volumes: Vec<u64> = bars.iter().map(|b| b.volume).collect();
        let tones = volume_tone::tones(&volumes, tone)
            .into_iter()
            .zip(bars)
            .map(|(t, b)| b.is_final.then_some(t))
            .collect();
        Some(Self { scale, profiles, tones })
    }

    /// Bars of `tone` among the final ones.
    fn count(&self, tone: Tone) -> usize {
        self.tones.iter().filter(|t| **t == Some(tone)).count()
    }
}

/// What a set of indicators was computed from: the chart's revision and the settings.
#[derive(Debug, Clone, Copy, PartialEq)]
struct IndicatorKey {
    rev: u64,
    vp: VpParams,
    tone: ToneParams,
}

/// Bars of one symbol over the last trading days up to one trading day.
#[derive(Debug, Clone)]
pub struct ChartState {
    /// Symbol shown
    pub symbol: Option<String>,
    /// Trading day of the latest value, the last shown day, `YYYYMMDD` (0 before the first load)
    pub day: u32,
    /// Load state
    pub load: ChartLoad,
    /// Bars in ascending end time, warm-up days included
    pub bars: Vec<BarItem>,
    /// Previous trading day's close, from the pushed values
    pub prev_close: Option<Price>,
    /// Loads of the window that failed in a row
    pub failures: u32,
    /// When the next load runs on its own (unix microseconds)
    pub retry_at_us: Option<u64>,
    /// Time between two loads that run on their own (microseconds)
    retry_us: u64,
    /// The part of the axis the plot shows
    view: ChartViewport,
    /// When the viewport last moved (unix microseconds)
    view_at_us: u64,
    /// When the pointer last held the plot (unix microseconds)
    held_at_us: u64,
    /// Prices the plot shows against the range its bars fill, and how far they are moved up or
    /// down
    price_zoom: PriceZoom,
    /// Bars of room right of the newest bar at the viewport's anchor
    pad: u8,
    /// End time of the newest bar when the viewport's offset was last kept on the same times
    anchor_us: Option<i64>,
    /// Trading days of the window loaded or being loaded, after the warm-up days (at least 1)
    days: u8,
    /// Trading days loaded in front of the shown ones
    warmup: u8,
    /// Dates the bar store has for the chart, once a complete load showed that it has no
    /// earlier bars, or while short loads are tried again
    available: Option<usize>,
    /// Dates of the last short load in a row
    short_dates: Option<usize>,
    /// Whether a load of the symbol had enough dates since the chart followed it
    history_seen: bool,
    /// Dates of the bar store's depth found by the last short load after the history was in;
    /// the quiet check one retry interval later ends when it finds the same
    depth: Option<usize>,
    /// Shown days, `YYYYMMDD` ascending
    shown: Vec<u32>,
    /// Index of the first bar of the first shown day (`bars.len()` when none)
    first_shown: usize,
    /// Changes of the bars and of the shown days
    rev: u64,
    /// When the last load started
    last_load_us: Option<u64>,
    /// Values pushed since the last successful load
    pushed: Vec<BarItem>,
    /// Values pushed while the running load runs
    early: Vec<BarItem>,
    /// The last indicators computed and what they were computed from
    indicators: Option<(IndicatorKey, Option<ChartIndicators>)>,
}

impl Default for ChartState {
    fn default() -> Self {
        Self::with_retry(DEFAULT_RETRY_US)
    }
}

/// The bar of a pushed value.
fn bar_of(d: &MarketData) -> BarItem {
    BarItem {
        bar_end_us: d.bar_end_us,
        open: d.open,
        high: d.high,
        low: d.low,
        close: d.close,
        volume: d.volume,
        is_final: d.is_final,
    }
}

/// Puts `bar` in place by its end time; a complete bar is never replaced by a forming one.
fn upsert(bars: &mut Vec<BarItem>, bar: BarItem) {
    match bars.binary_search_by_key(&bar.bar_end_us, |b| b.bar_end_us) {
        Ok(i) => {
            if bar.is_final || !bars[i].is_final {
                bars[i] = bar;
            }
        }
        Err(i) => bars.insert(i, bar),
    }
}

/// Adds `bar` where its end time is missing, or where it completes a forming bar; otherwise the
/// bar in place stays.
fn fill(bars: &mut Vec<BarItem>, bar: BarItem) {
    match bars.binary_search_by_key(&bar.bar_end_us, |b| b.bar_end_us) {
        Ok(i) => {
            if bar.is_final && !bars[i].is_final {
                bars[i] = bar;
            }
        }
        Err(i) => bars.insert(i, bar),
    }
}

/// Distinct Shanghai dates of `bars` (ascending end times).
fn distinct_dates(bars: &[BarItem]) -> usize {
    let mut dates: Vec<u32> = bars.iter().map(|b| bar_day(b.bar_end_us)).filter(|d| *d != 0).collect();
    dates.dedup();
    dates.len()
}

impl ChartState {
    /// An empty chart whose view spans one day, without warm-up days, whose loads that do not
    /// succeed are tried again every `retry_us`.
    pub fn with_retry(retry_us: u64) -> Self {
        let view = ChartViewport::reset(1.0);
        Self {
            symbol: None,
            day: 0,
            load: ChartLoad::Idle,
            bars: Vec::new(),
            prev_close: None,
            failures: 0,
            retry_at_us: None,
            retry_us: retry_us.max(1),
            view,
            view_at_us: 0,
            held_at_us: 0,
            price_zoom: PriceZoom::default(),
            pad: DEFAULT_PAD_BARS,
            anchor_us: None,
            days: window_days(view.needed_days()),
            warmup: 0,
            available: None,
            short_dates: None,
            history_seen: false,
            depth: None,
            shown: Vec::new(),
            first_shown: 0,
            rev: 0,
            last_load_us: None,
            pushed: Vec::new(),
            early: Vec::new(),
            indicators: None,
        }
    }

    /// The same chart viewing `span` trading days up to the newest day's end and loading the
    /// days that view reaches with their margin ([`window_days`]) after `warmup` warm-up days;
    /// nothing is loaded.
    pub fn with_view(mut self, span: f64, warmup: u8) -> Self {
        self.view = ChartViewport::reset(span);
        (self.days, self.warmup) = (window_days(self.view.needed_days()), warmup);
        self.refresh();
        self
    }

    /// The same chart keeping room for `pad` bars right of the newest bar (at most
    /// [`MAX_PAD_BARS`]).
    pub fn with_pad(mut self, pad: u8) -> Self {
        self.pad = pad.min(MAX_PAD_BARS);
        self
    }

    /// Longest time between two loads that run on their own (microseconds): the most a retry
    /// waits, and the least time between two reloads for missing bars.
    pub fn retry_us(&self) -> u64 {
        self.retry_us
    }

    /// Microseconds until the load is tried again after `failures` failed loads in a row:
    /// [`RETRY_FIRST_MS`] after the first, [`RETRY_GROWTH_PERMILLE`] per thousand of the previous
    /// delay after each further one, at most [`ChartState::retry_us`].
    pub fn retry_delay_us(&self, failures: u32) -> u64 {
        let attempt = usize::try_from(failures.saturating_sub(1)).unwrap_or(usize::MAX);
        let ms = backoff_ms_value(
            RETRY_FIRST_MS,
            self.retry_us.div_ceil(1_000),
            RETRY_GROWTH_PERMILLE,
            attempt,
        );
        ms.saturating_mul(1_000).min(self.retry_us).max(1)
    }

    /// Trading days of the window loaded or being loaded, after the warm-up days.
    #[cfg(test)]
    pub fn days(&self) -> u8 {
        self.days
    }

    /// Trading days loaded in front of the shown ones.
    #[cfg(test)]
    pub fn warmup(&self) -> u8 {
        self.warmup
    }

    /// The part of the axis the plot shows.
    pub fn viewport(&self) -> ChartViewport {
        self.view
    }

    /// Shows `view` (kept inside its limits) from `now_us` on. A viewport that reaches beyond
    /// the loaded window loads a larger one once it stayed unchanged for
    /// [`WINDOW_DEBOUNCE_US`] ([`ChartState::extend`]); a smaller one keeps what is loaded.
    pub fn set_viewport(&mut self, view: ChartViewport, now_us: u64) {
        let view = self.limited(view);
        if view != self.view {
            self.view = view;
            self.view_at_us = now_us;
        }
    }

    /// Notes that the pointer holds the plot at `now_us`, so "stick right" waits until it has let
    /// go ([`ChartState::stick_right_in`]).
    pub fn hold_viewport(&mut self, now_us: u64) {
        self.held_at_us = self.held_at_us.max(now_us);
    }

    /// For "stick right": microseconds from `now_us` until the viewport is to go back to the newest
    /// day's end ([`ChartState::back_to_latest`]; 0 when due), [`STICK_RIGHT_US`] after it or the
    /// prices last moved or the pointer last held the plot; `None` while it is there, also with
    /// prices moved up or down.
    pub fn stick_right_in(&self, now_us: u64) -> Option<u64> {
        (self.view.offset > 0.0).then(|| {
            self.view_at_us
                .max(self.held_at_us)
                .saturating_add(STICK_RIGHT_US)
                .saturating_sub(now_us)
        })
    }

    /// Moves the viewport back to the newest day's end, its span kept, from `now_us` on. Prices
    /// moved up or down go back to the middle of the bars' range with it, their zoom kept, when it
    /// lay more than [`STICK_RIGHT_UNSHIFT_SHARE`] of its span back; otherwise they stay.
    pub fn back_to_latest(&mut self, now_us: u64) {
        let far = self.view.offset > STICK_RIGHT_UNSHIFT_SHARE * self.view.span;
        self.set_viewport(self.view.latest(), now_us);
        if far {
            self.set_price_zoom(self.price_zoom.unshifted(), now_us);
        }
    }

    /// The prices the plot shows against the range its bars fill.
    pub fn price_zoom(&self) -> PriceZoom {
        self.price_zoom
    }

    /// Shows the prices `zoom` gives from `now_us` on; a change counts as a move of the viewport
    /// for "stick right" ([`ChartState::stick_right_in`]).
    pub fn set_price_zoom(&mut self, zoom: PriceZoom, now_us: u64) {
        if zoom != self.price_zoom {
            self.price_zoom = zoom;
            self.view_at_us = now_us;
        }
    }

    /// `view` inside its limits and, once the bar store is known to have no earlier bars, not
    /// panned beyond the oldest shown day: a day of it (the whole span when that is shorter)
    /// stays on the plot. Zooming out still reaches into the days without bars.
    fn limited(&self, view: ChartViewport) -> ChartViewport {
        let view = view.clamp();
        if self.available.is_none() {
            return view;
        }
        let max_offset = (self.shown.len() as f64 - self.lag() - view.span.min(1.0)).max(0.0);
        ChartViewport {
            offset: view.offset.min(max_offset),
            ..view
        }
        .clamp()
    }

    /// Trading days the viewport reaches back from the newest day's end: its own days and how far
    /// its anchor lies before that end ([`ChartViewport::reach`]).
    pub fn needed_days(&self) -> u8 {
        self.view.reach(self.lag())
    }

    /// Room right of the newest bar at the anchor, in axis minutes.
    fn pad_minutes(&self) -> f64 {
        f64::from(self.pad) * f64::from(BAR_MINUTES)
    }

    /// Trading days from the viewport's anchor to the newest day's end: more than 0 while the
    /// newest bar and its room end before it, less than 0 once the room reaches beyond it (after
    /// the close); 0 without a bar on the axis.
    fn lag(&self) -> f64 {
        let axis = DaysAxis::new(self.shown.clone());
        let anchor = self.bars.last().and_then(|b| axis.bar_end(b.bar_end_us));
        anchor.map_or(0.0, |end| (axis.span() - end - self.pad_minutes()) / axis.day_span())
    }

    /// The dates the bar store has for the chart once a complete load showed that it has no
    /// earlier bars; `None` while that is not known.
    pub fn exhausted(&self) -> Option<usize> {
        self.available
    }

    /// Whether the viewport reaches beyond the loaded window, and a larger window is still to
    /// be loaded once the viewport settles: a symbol is shown and the bar store is not known to
    /// have no earlier bars.
    pub fn wants_more(&self) -> bool {
        self.symbol.is_some() && self.available.is_none() && self.needed_days() > self.days
    }

    /// Microseconds from `now_us` until the larger window the viewport reaches is loaded (0 when
    /// due); `None` when it needs none ([`ChartState::wants_more`]).
    pub fn extend_in(&self, now_us: u64) -> Option<u64> {
        self.wants_more().then(|| {
            self.view_at_us
                .saturating_add(WINDOW_DEBOUNCE_US)
                .saturating_sub(now_us)
        })
    }

    /// Starts loading the larger window the viewport reaches once the viewport stayed unchanged
    /// for [`WINDOW_DEBOUNCE_US`]: the days it reaches with their margin ([`window_days`]). The
    /// bars shown stay until the load answers. `None` while none is due.
    pub fn extend(&mut self, now_us: u64) -> Option<LoadRequest> {
        if self.extend_in(now_us)? > 0 {
            return None;
        }
        self.days = window_days(self.needed_days());
        self.refresh();
        self.begin(now_us)
    }

    /// Shown days, `YYYYMMDD` ascending: every date that has bars, together with the chart's day
    /// when it is a trading weekday, except the `warmup` oldest. With fewer than `days + warmup`
    /// dates the warm-up days only take the dates beyond `days`, and with no more than `days`
    /// every date is shown.
    pub fn shown_days(&self) -> &[u32] {
        &self.shown
    }

    /// Placeholder days in front of the shown ones: the days the viewport reaches that are not
    /// shown (not loaded yet, or not in the bar store).
    pub fn placeholder_days(&self) -> usize {
        usize::from(self.needed_days()).saturating_sub(self.shown.len())
    }

    /// The axis of the placeholder days and the shown days, back to back, anchored at the newest
    /// bar's end and the room after it.
    pub fn axis(&self) -> DaysAxis {
        let axis = DaysAxis::new(self.shown.clone()).with_lead(self.placeholder_days());
        let anchor = self
            .bars
            .last()
            .and_then(|b| axis.bar_end(b.bar_end_us))
            .map(|end| end + self.pad_minutes());
        axis.with_anchor(anchor)
    }

    /// The shown days the viewport reaches into, oldest first.
    pub fn visible_days(&self) -> Vec<u32> {
        let axis = self.axis();
        let (from, to) = axis.window(self.view);
        axis.visible_days(from, to).to_vec()
    }

    /// Index in `bars` of the first bar of the first shown day; the bars before it belong to
    /// warm-up days (`bars.len()` when no bar is shown).
    pub fn first_shown(&self) -> usize {
        self.first_shown
    }

    /// A number that grows on every change of the bars or of the shown days (a load, a pushed
    /// value, a move to another day, another symbol or window); it never goes back while the
    /// chart lives.
    #[cfg(test)]
    pub fn rev(&self) -> u64 {
        self.rev
    }

    /// Indicators of the loaded bars for `vp` and `tone`, computed again in full only after the
    /// bars, the shown days or the settings changed; `None` without bars or when a price cannot
    /// be brought to the bars' largest scale.
    pub fn indicators(&mut self, vp: &VpParams, tone: &ToneParams) -> Option<&ChartIndicators> {
        let key = IndicatorKey {
            rev: self.rev,
            vp: *vp,
            tone: *tone,
        };
        if self.indicators.as_ref().is_none_or(|(k, _)| *k != key) {
            let started = std::time::Instant::now();
            let computed = ChartIndicators::of(&self.bars, vp, tone);
            if let Some(ind) = &computed {
                tracing::debug!(
                    "gui.app: chart.indicators segments={} pivots={} heavy={} light={} us={}",
                    ind.profiles.segments.len(),
                    ind.profiles.pivots.len(),
                    ind.count(Tone::Heavy),
                    ind.count(Tone::Light),
                    started.elapsed().as_micros()
                );
            }
            self.indicators = Some((key, computed));
        }
        self.computed_indicators(vp, tone)
    }

    /// The indicators [`ChartState::indicators`] computed last, while they are still those of
    /// the bars, `vp` and `tone`; `None` otherwise. Reading them needs no `&mut`, so the window
    /// can draw the bars and their indicators together.
    pub fn computed_indicators(&self, vp: &VpParams, tone: &ToneParams) -> Option<&ChartIndicators> {
        let key = IndicatorKey {
            rev: self.rev,
            vp: *vp,
            tone: *tone,
        };
        self.indicators
            .as_ref()
            .filter(|(k, _)| *k == key)
            .and_then(|(_, ind)| ind.as_ref())
    }

    /// Shows `symbol` (or nothing) up to trading day `day` from `now_us` on; returns the load to
    /// run: the days the viewport reaches with their margin ([`window_days`]). Nothing of the
    /// previous symbol stays, a pending retry included; the viewport's span, the warm-up days, the
    /// room right of the newest bar and the retry interval stay, the viewport goes to its anchor
    /// and the prices back to the range the bars fill ([`ChartState::price_zoom`]).
    pub fn follow(&mut self, symbol: Option<String>, day: u32, now_us: u64) -> Option<LoadRequest> {
        *self = ChartState {
            symbol,
            rev: self.rev,
            ..ChartState::with_retry(self.retry_us)
                .with_view(self.view.span, self.warmup)
                .with_pad(self.pad)
        };
        self.move_to(day, now_us)
    }

    /// Loads the window again at once, keeping the bars shown until it answers (after a
    /// reconnect); returns the load to run.
    pub fn reload(&mut self, now_us: u64) -> Option<LoadRequest> {
        self.begin(now_us)
    }

    /// The load that is due at `now_us` (a retry after a failed load, or a reload after missing
    /// bars), started; `None` while a load runs or none is due.
    pub fn due(&mut self, now_us: u64) -> Option<LoadRequest> {
        if matches!(self.load, ChartLoad::Idle | ChartLoad::Loading) || self.retry_at_us.is_none_or(|t| now_us < t) {
            return None;
        }
        self.begin(now_us)
    }

    /// Microseconds from `now_us` until the next load runs on its own; `None` when none is
    /// scheduled or a load runs.
    pub fn retry_in(&self, now_us: u64) -> Option<u64> {
        if matches!(self.load, ChartLoad::Idle | ChartLoad::Loading) {
            return None;
        }
        self.retry_at_us.map(|t| t.saturating_sub(now_us))
    }

    /// Moves to another trading day and loads its window; the bars stay until the load answers,
    /// the previous days still being on the axis. The viewport stays where it is (its anchor is
    /// the newest bar); one that then reaches beyond the window widens the window of this load.
    /// Whether the bar store has earlier bars is not known any more.
    fn move_to(&mut self, day: u32, now_us: u64) -> Option<LoadRequest> {
        self.day = day;
        self.failures = 0;
        self.available = None;
        self.short_dates = None;
        self.depth = None;
        self.refresh();
        if self.needed_days() > self.days {
            self.days = window_days(self.needed_days());
        }
        self.refresh();
        self.begin(now_us)
    }

    fn begin(&mut self, now_us: u64) -> Option<LoadRequest> {
        let symbol = self.symbol.clone()?;
        self.load = ChartLoad::Loading;
        self.early.clear();
        self.retry_at_us = None;
        self.last_load_us = Some(now_us);
        Some(LoadRequest {
            symbol,
            day: self.day,
            days: self.days,
            warmup: self.warmup,
        })
    }

    /// Counts a change of the bars or of the window, works out the shown days and the first shown
    /// bar again (see [`ChartState::shown_days`]), and keeps a viewport moved back from its anchor
    /// on the same times when the newest bar moved ([`ChartState::keep_times`]).
    fn refresh(&mut self) {
        self.rev = self.rev.wrapping_add(1);
        let dates: Vec<u32> = self.bars.iter().map(|b| bar_day(b.bar_end_us)).collect();
        let mut days: Vec<u32> = dates.iter().copied().filter(|d| *d != 0).collect();
        days.dedup();
        if self.day != 0 && trading_weekday(self.day) && !days.contains(&self.day) {
            days.push(self.day);
            days.sort_unstable();
        }
        let n = days.len();
        let shown = n
            .saturating_sub(usize::from(self.warmup))
            .max(n.min(usize::from(self.days)));
        self.shown = days.split_off(n - shown);
        self.first_shown = self
            .shown
            .first()
            .map_or(self.bars.len(), |first| dates.partition_point(|d| d < first));
        self.keep_times();
    }

    /// Moves the offset of a viewport moved back from its anchor by as much as the newest bar
    /// moved on the axis since the last call, so the plot stays on the same times while the
    /// anchor moves with new bars; a viewport at its anchor follows them.
    fn keep_times(&mut self) {
        let newest = self.bars.last().map(|b| b.bar_end_us);
        if let (Some(old), Some(new)) = (self.anchor_us, newest) {
            if old != new && self.view.offset > 0.0 {
                let axis = DaysAxis::new(self.shown.clone());
                if let (Some(a), Some(b)) = (axis.bar_end(old), axis.bar_end(new)) {
                    self.view = ChartViewport {
                        offset: self.view.offset + (b - a) / axis.day_span(),
                        ..self.view
                    }
                    .clamp();
                }
            }
        }
        self.anchor_us = newest;
    }

    /// Keeps the bars of the last `warmup + days` dates that have bars.
    fn trim(&mut self) {
        let keep = usize::from(self.days) + usize::from(self.warmup);
        let (mut dates, mut last) = (0usize, None);
        let cut = self.bars.iter().rposition(|b| {
            let day = bar_day(b.bar_end_us);
            if last != Some(day) {
                last = Some(day);
                dates += 1;
            }
            dates > keep
        });
        if let Some(i) = cut {
            self.bars.drain(..=i);
        }
    }

    /// Bars of the chart's day (the last shown day) that should exist before the bar ending at
    /// `end_us` but are missing: since the previous bar shown, or since the session start when
    /// the day has none before it. Earlier days are not looked at.
    fn missing_before(&self, end_us: i64) -> usize {
        let prev = self.bars.iter().rev().map(|b| b.bar_end_us).find(|e| *e < end_us);
        TradingAxis::cna()
            .bar_ends(self.day)
            .into_iter()
            .filter(|e| *e < end_us && prev.is_none_or(|p| *e > p))
            .count()
    }

    /// Whether `req` is the load the chart waits for.
    pub fn awaits(&self, req: &LoadRequest) -> bool {
        matches!(self.load, ChartLoad::Loading)
            && self.day == req.day
            && self.days == req.days
            && self.warmup == req.warmup
            && self.symbol.as_deref() == Some(req.symbol.as_str())
    }

    /// Takes the result of `req` at `now_us`; `false` when the chart no longer waits for it. A
    /// failure keeps the bars shown and schedules the next try after the backoff's delay
    /// ([`ChartState::retry_delay_us`]). A complete load with fewer dates than `days + warmup` is
    /// short; its bars are taken, and whether the symbol's history was in tells whether it is
    /// tried again like a failure or succeeds with the bar store's depth found (see the module
    /// documentation). A load cut off at its page limit is not short.
    pub fn on_loaded(&mut self, req: &LoadRequest, result: Result<BarsCollection, ClientError>, now_us: u64) -> bool {
        if !self.awaits(req) {
            return false;
        }
        let outcome = match result {
            Err(e) => Outcome::Failed(LoadFailure::Error(e)),
            Ok(c) if c.end == BarsEnd::Failed => Outcome::Failed(LoadFailure::Result {
                result: c.result,
                reject_code: c.reject_code,
            }),
            Ok(c) if c.end == BarsEnd::Cancelled => {
                return false;
            }
            Ok(c) => {
                let dates = distinct_dates(&c.bars);
                let window = usize::from(self.days) + usize::from(self.warmup);
                let short = c.end == BarsEnd::Complete && dates < window;
                self.available = short.then_some(dates);
                self.merge(c.bars);
                self.trim();
                self.refresh();
                self.view = self.limited(self.view);
                self.short_outcome(short, dates, window)
            }
        };
        match outcome {
            Outcome::Failed(f) => {
                self.load = ChartLoad::Failed(f);
                self.failures = self.failures.saturating_add(1);
                self.retry_at_us = Some(now_us.saturating_add(self.retry_delay_us(self.failures)));
            }
            Outcome::Ready { check } => {
                self.load = ChartLoad::Ready;
                self.failures = 0;
                self.retry_at_us = check.then(|| now_us.saturating_add(self.retry_us));
            }
        }
        self.early.clear();
        true
    }

    /// What a complete load with `dates` of the `window` dates asked for makes of the load (see
    /// the module documentation):
    ///
    /// - not `short`: a success, and the symbol's history is in;
    /// - short after the history was in: a success with the bar store's depth, checked once more
    ///   one retry interval later unless this load was that check and found the same dates;
    /// - short before: a short load to try again, from the backoff's first delay when it has more
    ///   dates than the one before, or a success once it has as many after a wait as long as the
    ///   retry interval.
    fn short_outcome(&mut self, short: bool, dates: usize, window: usize) -> Outcome {
        if !short {
            (self.short_dates, self.depth, self.history_seen) = (None, None, true);
            return Outcome::Ready { check: false };
        }
        if self.history_seen {
            let checked = self.depth == Some(dates);
            self.depth = Some(dates);
            return Outcome::Ready { check: !checked };
        }
        let same = self.short_dates == Some(dates);
        let waited_longest = self.failures > 0 && self.retry_delay_us(self.failures) >= self.retry_us;
        if same && waited_longest {
            self.short_dates = None;
            return Outcome::Ready { check: false };
        }
        if !same {
            self.failures = 0;
        }
        self.short_dates = Some(dates);
        Outcome::Failed(LoadFailure::Short { dates, window })
    }

    /// The loaded bars with the values pushed since the last successful load (see the module
    /// documentation).
    fn merge(&mut self, loaded: Vec<BarItem>) {
        let mut bars: Vec<BarItem> = Vec::with_capacity(loaded.len() + self.pushed.len());
        for bar in loaded {
            upsert(&mut bars, bar);
        }
        for bar in std::mem::take(&mut self.pushed) {
            fill(&mut bars, bar);
        }
        for bar in std::mem::take(&mut self.early) {
            upsert(&mut bars, bar);
        }
        self.bars = bars;
    }

    /// Takes a pushed value at `now_us`; returns a load to run when the value moves the chart to
    /// another trading day, or reveals missing bars and the last load started at least one
    /// interval ago (sooner, the reload is scheduled for then).
    pub fn on_data(&mut self, d: &MarketData, now_us: u64) -> Option<LoadRequest> {
        if d.market != Market::CnA || self.symbol.as_deref() != Some(d.symbol.as_str()) {
            return None;
        }
        let mut load = None;
        if d.trading_day != 0 && d.trading_day != self.day {
            load = self.move_to(d.trading_day, now_us);
            self.prev_close = None;
        }
        if d.prev_close.is_some() {
            self.prev_close = d.prev_close;
        }
        if matches!(self.load, ChartLoad::Idle) {
            return load;
        }
        let bar = bar_of(d);
        let gap = load.is_none() && matches!(self.load, ChartLoad::Ready) && self.missing_before(bar.bar_end_us) > 0;
        upsert(&mut self.bars, bar.clone());
        upsert(&mut self.pushed, bar.clone());
        if matches!(self.load, ChartLoad::Loading) {
            upsert(&mut self.early, bar);
        }
        self.refresh();
        if gap {
            let at = self.last_load_us.map_or(now_us, |t| t.saturating_add(self.retry_us));
            if now_us >= at {
                load = self.begin(now_us);
            } else {
                self.retry_at_us = Some(self.retry_at_us.map_or(at, |r| r.min(at)));
            }
        }
        load
    }
}

/// The price at height `y` of a plot from `top` to `bottom` that shows `lo` at its bottom and
/// `hi` at its top; `y` is kept inside the plot.
pub fn value_at(y: f32, top: f32, bottom: f32, lo: f64, hi: f64) -> f64 {
    let height = f64::from(bottom - top);
    if height <= 0.0 {
        return lo;
    }
    lo + (hi - lo) * (f64::from(bottom - y.clamp(top, bottom)) / height)
}

/// `value` rounded to the nearest tick of `scale` (half a tick up), at least one tick; `None` for
/// a value that is not a finite number.
pub fn tick_price(value: f64, scale: u8) -> Option<Price> {
    let ticks = (value * 10f64.powi(i32::from(scale))).round().max(1.0);
    if !value.is_finite() || !ticks.is_finite() || ticks >= i64::MAX as f64 {
        return None;
    }
    Price::new(ticks as i64, scale)
}

/// Minutes since local midnight.
fn minute_of(t: NaiveTime) -> u32 {
    t.num_seconds_from_midnight() / 60
}

/// `HH:MM` of a minute of the day.
fn hhmm(minute: u32) -> String {
    format!("{:02}:{:02}", minute / 60, minute % 60)
}

/// Where a time label sits against its position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Anchor {
    /// Text starts at the position (the start of a session or a day)
    Start,
    /// Text is centred on the position
    Middle,
    /// Text ends at the position (the end of the last session)
    End,
}

/// A label of the time axis.
#[derive(Debug, Clone, PartialEq)]
pub struct AxisLabel {
    /// Position in axis minutes
    pub pos: f64,
    /// `HH:MM`, `HH:MM/HH:MM` where two sessions join, or `M/D` at a day's start
    pub text: String,
    /// Placement
    pub anchor: Anchor,
    /// Weekday of a date label, 0 for Monday to 6 for Sunday (`None` for a time label); the
    /// window writes it after the date in its language (`10/28 (Wed)`)
    pub weekday: Option<usize>,
}

/// The time axis of a trading day: the sessions back to back, the breaks between them left out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TradingAxis {
    /// Sessions as `[start, end]` in minutes since local midnight, in order
    segments: Vec<(u32, u32)>,
}

impl TradingAxis {
    /// The A-share axis: continuous trading and the closing auction of the market parameters,
    /// touching windows merged (09:30–11:30, 13:00–15:00).
    pub fn cna() -> Self {
        let mut segments: Vec<(u32, u32)> = Vec::new();
        for w in MarketParams::cna_default()
            .sessions
            .iter()
            .filter(|w| w.kind != SessionKind::OpeningAuction)
        {
            let (start, end) = (minute_of(w.start), minute_of(w.end));
            match segments.last_mut() {
                Some(last) if last.1 == start => {
                    last.1 = end;
                }
                _ => segments.push((start, end)),
            }
        }
        Self { segments }
    }

    /// Sessions as `[start, end]` minutes since local midnight. The window draws them through
    /// [`TradingAxis::labels`].
    #[cfg(test)]
    pub fn segments(&self) -> &[(u32, u32)] {
        &self.segments
    }

    /// Length of the axis in minutes: the trading minutes of every session.
    pub fn span(&self) -> f64 {
        f64::from(self.segments.iter().map(|(s, e)| e - s).sum::<u32>())
    }

    /// Axis position of the start of each session.
    fn offsets(&self) -> Vec<f64> {
        let mut at = 0.0;
        self.segments
            .iter()
            .map(|(s, e)| {
                let here = at;
                at += f64::from(e - s);
                here
            })
            .collect()
    }

    /// Axis position of a local time of day in minutes; `None` outside every session. Where two
    /// sessions join, the end of one and the start of the next share a position.
    pub fn position(&self, minute: f64) -> Option<f64> {
        self.segments
            .iter()
            .zip(self.offsets())
            .find(|((s, e), _)| minute >= f64::from(*s) && minute <= f64::from(*e))
            .map(|((s, _), off)| off + minute - f64::from(*s))
    }

    /// Axis position of the middle of the bar ending at `bar_end_us`; `None` when the bar does
    /// not lie inside a session. The window places bars through [`DaysAxis::bar_center`].
    #[cfg(test)]
    pub fn bar_center(&self, bar_end_us: i64) -> Option<f64> {
        self.center_at(utc_to_market_local(Market::CnA, bar_end_us)?.time())
    }

    /// Axis position of the middle of the bar ending at local time `end`; `None` when the bar
    /// does not lie inside a session.
    fn center_at(&self, end: NaiveTime) -> Option<f64> {
        let end_min = f64::from(end.num_seconds_from_midnight()) / 60.0;
        let start_min = end_min - f64::from(BAR_MINUTES);
        let inside = self
            .segments
            .iter()
            .any(|(s, e)| start_min >= f64::from(*s) && end_min <= f64::from(*e));
        if !inside {
            return None;
        }
        self.position(end_min - f64::from(BAR_MINUTES) / 2.0)
    }

    /// Time labels: the first session's start, every hour after a session's start, one label
    /// where two sessions join (`11:30/13:00`), and the last session's end.
    pub fn labels(&self) -> Vec<AxisLabel> {
        let mut out = Vec::new();
        for (k, ((s, e), off)) in self.segments.iter().zip(self.offsets()).enumerate() {
            if k == 0 {
                out.push(AxisLabel {
                    pos: off,
                    text: hhmm(*s),
                    anchor: Anchor::Start,
                    weekday: None,
                });
            }
            let mut m = s + 60;
            while m + 30 <= *e {
                out.push(AxisLabel {
                    pos: off + f64::from(m - s),
                    text: hhmm(m),
                    anchor: Anchor::Middle,
                    weekday: None,
                });
                m += 60;
            }
            let end = off + f64::from(e - s);
            match self.segments.get(k + 1) {
                Some((next, _)) => out.push(AxisLabel {
                    pos: end,
                    text: format!("{}/{}", hhmm(*e), hhmm(*next)),
                    anchor: Anchor::Middle,
                    weekday: None,
                }),
                None => out.push(AxisLabel {
                    pos: end,
                    text: hhmm(*e),
                    anchor: Anchor::End,
                    weekday: None,
                }),
            }
        }
        out
    }

    /// UTC microseconds of the end of every bar of trading day `day` (`YYYYMMDD`), in order:
    /// 09:35 … 11:30, 13:05 … 15:00 for A-shares.
    pub fn bar_ends(&self, day: u32) -> Vec<i64> {
        let Some(date) = day_date(day) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (s, e) in &self.segments {
            let mut m = s + BAR_MINUTES;
            while m <= *e {
                let end = NaiveTime::from_hms_opt(m / 60, m % 60, 0)
                    .and_then(|t| market_local_to_utc(Market::CnA, NaiveDateTime::new(date, t)));
                out.extend(end);
                m += BAR_MINUTES;
            }
        }
        out
    }

    /// UTC microseconds of the first session's start and the last session's end on trading
    /// day `day` (`YYYYMMDD`).
    pub fn day_range(&self, day: u32) -> Option<(i64, i64)> {
        let date = day_date(day)?;
        let (first, last) = (self.segments.first()?.0, self.segments.last()?.1);
        let at = |minute: u32| {
            let time = NaiveTime::from_hms_opt(minute / 60, minute % 60, 0)?;
            market_local_to_utc(Market::CnA, NaiveDateTime::new(date, time))
        };
        Some((at(first)?, at(last)?))
    }

    /// Number of bar slots of a day (48 for A-shares).
    fn slots(&self) -> usize {
        self.segments
            .iter()
            .map(|(s, e)| ((e - s) / BAR_MINUTES) as usize)
            .sum()
    }

    /// Where the local time `minute` (minutes since midnight, seconds as a fraction) lies in a day:
    /// its position in the day's axis minutes, why it does not lie in a bar slot (`None` when it
    /// does), and the index of the slot it is counted with.
    ///
    /// The slot ending at `e` holds the times after `e - 5 min` up to `e`. A time in a slot is
    /// placed at the slot's centre. The open (and before it) is the first slot, the close and after
    /// it the last, and a time in a break is placed where the sessions join and counted with the
    /// slot before the break.
    fn locate(&self, minute: f64) -> (f64, Option<SnapReason>, usize) {
        let bar = f64::from(BAR_MINUTES);
        let mut base = 0;
        for (k, ((s, e), off)) in self.segments.iter().zip(self.offsets()).enumerate() {
            let (s, e) = (f64::from(*s), f64::from(*e));
            if minute <= s {
                return if k == 0 {
                    (off + bar / 2.0, Some(SnapReason::BeforeOpen), 0)
                } else {
                    (off, Some(SnapReason::LunchBreak), base - 1)
                };
            }
            let slots = ((e - s) / bar) as usize;
            if minute <= e {
                let slot = (((minute - s) / bar).ceil() as usize).clamp(1, slots) - 1;
                return (off + slot as f64 * bar + bar / 2.0, None, base + slot);
            }
            base += slots;
        }
        let last = base.saturating_sub(1);
        (self.span() - bar / 2.0, Some(SnapReason::AfterClose), last)
    }

    /// The slot of the day that axis minute `within` of the day lies in.
    fn slot_at(&self, within: f64) -> usize {
        ((within / f64::from(BAR_MINUTES)).floor().max(0.0) as usize).min(self.slots().saturating_sub(1))
    }
}

/// Where a time falls on the axis of the shown days.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Placement {
    /// In a bar slot of a shown day: the axis position of the slot's centre
    At(f64),
    /// Not in a bar slot of a shown day: the position it is drawn at instead
    Snapped {
        /// Axis position
        pos: f64,
        /// Why the time is not in a slot
        why: SnapReason,
    },
    /// Before the first shown day: no place on the axis
    Before,
}

impl Placement {
    /// The axis position, `None` for a time before the axis.
    pub fn pos(self) -> Option<f64> {
        match self {
            Self::At(pos) | Self::Snapped { pos, .. } => Some(pos),
            Self::Before => None,
        }
    }
}

/// Why a time is drawn away from where it lies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapReason {
    /// Between the sessions of a shown day: where they join
    LunchBreak,
    /// At or before the open of a shown day: the first slot of the day
    BeforeOpen,
    /// After the close of a shown day: the last slot of the day
    AfterClose,
    /// On a day between two shown days that is not shown (a weekend, a holiday, a day without
    /// bars): where the shown day before ends and the next begins
    NotATradingDay,
    /// After the newest shown day: counted in the weekdays that follow it, of which holidays are
    /// not known
    Future,
}

/// Furthest ahead of the newest shown day, in days, that [`DaysAxis::time_at`] answers.
const MAX_AHEAD_DAYS: f64 = 36_500.0;

/// Whether `date` is a Monday to Friday.
fn is_weekday(date: NaiveDate) -> bool {
    date.weekday().num_days_from_monday() < 5
}

/// Number of `date` among the weekdays counted from 0001-01-01 (a Monday); a Saturday or Sunday has
/// the number of the Friday before it.
fn weekday_ordinal(date: NaiveDate) -> i64 {
    let days = i64::from(date.num_days_from_ce()) - 1;
    days.div_euclid(7) * 5 + days.rem_euclid(7).min(4)
}

/// The weekday that has number `ordinal` ([`weekday_ordinal`]); `None` outside the calendar.
fn weekday_of_ordinal(ordinal: i64) -> Option<NaiveDate> {
    let days = ordinal
        .div_euclid(5)
        .checked_mul(7)?
        .checked_add(ordinal.rem_euclid(5) + 1)?;
    NaiveDate::from_num_days_from_ce_opt(i32::try_from(days).ok()?)
}

/// `time_us` moved by `n` 5-minute bar slots of the A-share sessions, back for a negative `n`:
/// breaks, nights and weekends hold no slot, so 11:20 moved by 3 is 13:05 and Friday 14:55 moved by
/// 2 is Monday 09:35. Holidays are not known and count as weekdays. A time that is not in a slot is
/// first counted as [`DaysAxis::position_at`] places it (a time in the midday break is the slot
/// ending 11:30, one after the close the last slot, one before the open the first, one on a weekend
/// the Friday's last); a time that cannot be converted, or a result outside the calendar, comes
/// back unchanged.
pub fn shift_slots(time_us: i64, n: i64) -> i64 {
    let axis = TradingAxis::cna();
    let Some(local) = utc_to_market_local(Market::CnA, time_us) else {
        return time_us;
    };
    let per_day = axis.slots() as i64;
    let slot = if is_weekday(local.date()) {
        let time = local.time();
        let minute = f64::from(time.num_seconds_from_midnight()) / 60.0 + f64::from(time.nanosecond()) / 6e10;
        axis.locate(minute).2 as i64
    } else {
        per_day - 1
    };
    let index = weekday_ordinal(local.date()) * per_day + slot;
    let moved = index.saturating_add(n);
    weekday_of_ordinal(moved.div_euclid(per_day))
        .and_then(|date| {
            axis.bar_ends(day_number(date))
                .get(moved.rem_euclid(per_day) as usize)
                .copied()
        })
        .unwrap_or(time_us)
}

/// Least distance in pixels between the starts of two labelled days on an axis of several days
/// (`10/28 (Wed)` takes about 80 px).
pub const MIN_LABEL_PX: f64 = 90.0;

/// Width in pixels a day needs on an axis of several days for a line at every day's start;
/// narrower days have one at each labelled day only.
pub const MIN_DAY_PX_FOR_LINES: f64 = 6.0;

/// Every how many days a date is labelled when a day is `day_px` pixels wide: the fewest days
/// that are at least [`MIN_LABEL_PX`] apart (1 for wide days; the newest day only for a width
/// that is not a positive number).
pub fn label_step(day_px: f64) -> usize {
    if day_px.is_nan() || day_px <= 0.0 {
        return usize::MAX;
    }
    ((MIN_LABEL_PX / day_px).ceil() as usize).max(1)
}

/// The entries of `centers` (a bar's index and the axis position of its centre, positions
/// ascending) whose bars reach into `[from, to]`, a bar reaching `half` minutes on either side of
/// its centre.
pub fn visible_bars(centers: &[(usize, f64)], from: f64, to: f64, half: f64) -> &[(usize, f64)] {
    let start = centers.partition_point(|(_, p)| p + half < from);
    let end = centers.partition_point(|(_, p)| p - half <= to).max(start);
    &centers[start..end]
}

/// The time axis of several trading days back to back, each laid out as a [`TradingAxis`]: the
/// end of one day's last session touches the start of the next day's first, so nights, weekends
/// and holidays take no room. Placeholder days without bars may come first, for days a view
/// reaches that are not loaded or not in the bar store. A viewport counts back from the axis's
/// anchor, its end unless set ([`DaysAxis::with_anchor`]).
#[derive(Debug, Clone, PartialEq)]
pub struct DaysAxis {
    /// Axis of one day
    day: TradingAxis,
    /// Placeholder days in front of the first day
    lead: usize,
    /// Days on the axis after the placeholder days, `YYYYMMDD` ascending
    days: Vec<u32>,
    /// Position a viewport counts back from; the axis's end when `None`
    anchor: Option<f64>,
}

impl DaysAxis {
    /// The A-share axis of `days` (`YYYYMMDD`; put in ascending order, repeats dropped): the shown
    /// days only, warm-up days are not on it. Without days it is the axis of one day with no day
    /// on it.
    pub fn new(mut days: Vec<u32>) -> Self {
        days.sort_unstable();
        days.dedup();
        Self {
            day: TradingAxis::cna(),
            lead: 0,
            days,
            anchor: None,
        }
    }

    /// The same axis with `lead` placeholder days in front of its days.
    pub fn with_lead(mut self, lead: usize) -> Self {
        self.lead = lead;
        self
    }

    /// The same axis with a viewport counting back from position `anchor` (from its end when
    /// `None`); the anchor may lie beyond the axis's end.
    pub fn with_anchor(mut self, anchor: Option<f64>) -> Self {
        self.anchor = anchor;
        self
    }

    /// Days on the axis after the placeholder days, `YYYYMMDD` ascending.
    pub fn days(&self) -> &[u32] {
        &self.days
    }

    /// Length of one day on the axis in minutes (240 for A-shares).
    pub fn day_span(&self) -> f64 {
        self.day.span()
    }

    /// Placeholder days and days on the axis, at least one.
    fn slots(&self) -> usize {
        (self.lead + self.days.len()).max(1)
    }

    /// Length of the axis in minutes: one day's length for each placeholder day and each day, at
    /// least one.
    pub fn span(&self) -> f64 {
        self.day.span() * self.slots() as f64
    }

    /// Axis position of the start of `day`.
    fn offset(&self, day: u32) -> Option<f64> {
        self.days
            .binary_search(&day)
            .ok()
            .map(|k| (self.lead + k) as f64 * self.day.span())
    }

    /// `[start, end]` of the placeholder days on the axis; `None` without any.
    pub fn placeholder(&self) -> Option<(f64, f64)> {
        (self.lead > 0).then(|| (0.0, self.lead as f64 * self.day.span()))
    }

    /// `[from, to]` on the axis of `view`, counted back from the axis's anchor.
    pub fn window(&self, view: ChartViewport) -> (f64, f64) {
        let (end, day) = (self.anchor.unwrap_or_else(|| self.span()), self.day.span());
        (end - (view.offset + view.span) * day, end - view.offset * day)
    }

    /// The days whose extent overlaps `(from, to)` on the axis by more than a rounding error.
    pub fn visible_days(&self, from: f64, to: f64) -> &[u32] {
        let eps = 1e-6 * self.day.span();
        let reaches = |k: usize| {
            let (start, end) = (
                ((self.lead + k) as f64) * self.day.span(),
                ((self.lead + k + 1) as f64) * self.day.span(),
            );
            end > from + eps && start < to - eps
        };
        let first = (0..self.days.len()).find(|k| reaches(*k)).unwrap_or(self.days.len());
        let end = (first..self.days.len())
            .take_while(|k| reaches(*k))
            .last()
            .map_or(first, |k| k + 1);
        &self.days[first..end]
    }

    /// Axis position of the middle of the bar ending at `bar_end_us`; `None` for a bar of a day
    /// not on the axis (a warm-up day) or outside the sessions.
    pub fn bar_center(&self, bar_end_us: i64) -> Option<f64> {
        let end = utc_to_market_local(Market::CnA, bar_end_us)?;
        Some(self.offset(day_number(end.date()))? + self.day.center_at(end.time())?)
    }

    /// Axis position of the end of the bar ending at `bar_end_us`; `None` like
    /// [`DaysAxis::bar_center`].
    pub fn bar_end(&self, bar_end_us: i64) -> Option<f64> {
        self.bar_center(bar_end_us)
            .map(|center| center + f64::from(BAR_MINUTES) / 2.0)
    }

    /// Where `time_us` (UTC microseconds, a time of a bar's end or any other) falls on the axis: in
    /// the slot `(end - 5 min, end]` it belongs to on a shown day ([`Placement::At`]), snapped to
    /// the nearest place the axis has for it otherwise ([`SnapReason`]), or [`Placement::Before`]
    /// when it lies before the first shown day (or the axis has no day).
    ///
    /// After the newest shown day the axis goes on over the weekdays that follow, each as long as a
    /// shown day (the viewport's room right of the newest bar lies there after the close), and those
    /// times are [`SnapReason::Future`]. Placeholder days only lie before the first shown day.
    pub fn position_at(&self, time_us: i64) -> Placement {
        let (Some(local), Some(&first), Some(&last)) = (
            utc_to_market_local(Market::CnA, time_us),
            self.days.first(),
            self.days.last(),
        ) else {
            return Placement::Before;
        };
        let date = local.date();
        let day = day_number(date);
        if day < first {
            return Placement::Before;
        }
        let time = local.time();
        let minute = f64::from(time.num_seconds_from_midnight()) / 60.0 + f64::from(time.nanosecond()) / 6e10;
        let (within, why, _) = self.day.locate(minute);
        let day_len = self.day.span();
        if let Ok(k) = self.days.binary_search(&day) {
            let pos = (self.lead + k) as f64 * day_len + within;
            return why.map_or(Placement::At(pos), |why| Placement::Snapped { pos, why });
        }
        if day < last {
            let next = self.days.partition_point(|d| *d < day);
            let pos = (self.lead + next) as f64 * day_len;
            return Placement::Snapped {
                pos,
                why: SnapReason::NotATradingDay,
            };
        }
        let Some(last_date) = day_date(last) else {
            return Placement::Before;
        };
        let between = weekday_ordinal(date) - weekday_ordinal(last_date) - i64::from(is_weekday(date));
        let within = if is_weekday(date) { within } else { 0.0 };
        Placement::Snapped {
            pos: self.span() + between as f64 * day_len + within,
            why: SnapReason::Future,
        }
    }

    /// The end of the bar slot at axis position `pos` (UTC microseconds), the inverse of
    /// [`DaysAxis::position_at`] for a slot's position; a position at the join of two sessions is
    /// the first slot of the second. Past the newest shown day the slots are those of the weekdays
    /// that follow it. `None` for a position before the first shown day (the placeholder days
    /// included), without a day on the axis, or absurdly far ahead.
    pub fn time_at(&self, pos: f64) -> Option<i64> {
        let last = *self.days.last()?;
        let day_len = self.day.span();
        let rel = pos - self.lead as f64 * day_len;
        if !rel.is_finite() || rel < 0.0 || rel / day_len > MAX_AHEAD_DAYS {
            return None;
        }
        let k = (rel / day_len).floor() as usize;
        let day = match self.days.get(k) {
            Some(day) => *day,
            None => {
                let ahead = i64::try_from(k - self.days.len()).ok()? + 1;
                day_number(weekday_of_ordinal(weekday_ordinal(day_date(last)?) + ahead)?)
            }
        };
        let slot = self.day.slot_at(rel - k as f64 * day_len);
        self.day.bar_ends(day).get(slot).copied()
    }

    /// `[start, end]` of `day` on the axis; `None` for a day not on it.
    pub fn day_extent(&self, day: u32) -> Option<(f64, f64)> {
        let start = self.offset(day)?;
        Some((start, start + self.day.span()))
    }

    /// Axis positions where one day ends and the next starts, in order, the end of the
    /// placeholder days included (none with one day).
    pub fn boundaries(&self) -> Vec<f64> {
        (self.lead.max(1)..self.lead + self.days.len())
            .map(|k| k as f64 * self.day.span())
            .collect()
    }

    /// Whether day `k` of the axis's days is labelled when a day is `day_px` pixels wide: every
    /// [`label_step`]-th day counted back from the newest, which is always labelled.
    fn labelled(&self, k: usize, day_px: f64) -> bool {
        (self.days.len() - 1 - k).is_multiple_of(label_step(day_px))
    }

    /// Labels at `px_per_minute` pixels per axis minute. With one day (or none) and no
    /// placeholder day the labels of [`TradingAxis::labels`]. Otherwise `M/D` and the weekday at
    /// the start of every [`label_step`]-th day counted back from the newest (placeholder days
    /// have none), and when a day is at least [`MIN_DAY_PX_FOR_TIMES`] wide also the times
    /// inside each day and the end of the last.
    pub fn labels(&self, px_per_minute: f64) -> Vec<AxisLabel> {
        let all = self.day.labels();
        if self.lead + self.days.len() <= 1 {
            return all;
        }
        let day_span = self.day.span();
        let day_px = day_span * px_per_minute;
        let times = day_px >= MIN_DAY_PX_FOR_TIMES;
        let mut out = Vec::new();
        for (k, day) in self.days.iter().enumerate() {
            let off = (self.lead + k) as f64 * day_span;
            if self.labelled(k, day_px) {
                out.push(AxisLabel {
                    pos: off,
                    text: month_day(*day),
                    anchor: Anchor::Start,
                    weekday: weekday_index(*day),
                });
            }
            if times {
                out.extend(
                    all.iter()
                        .filter(|l| l.pos > 0.0 && l.pos < day_span)
                        .map(|l| AxisLabel {
                            pos: off + l.pos,
                            ..l.clone()
                        }),
                );
            }
        }
        if times && !self.days.is_empty() {
            out.extend(all.iter().filter(|l| l.pos >= day_span).map(|l| AxisLabel {
                pos: self.span(),
                ..l.clone()
            }));
        }
        out
    }

    /// Axis positions of the lines between days at `px_per_minute` pixels per axis minute: every
    /// [`DaysAxis::boundaries`] while a day is at least [`MIN_DAY_PX_FOR_LINES`] wide, otherwise
    /// the starts of the labelled days only.
    pub fn separators(&self, px_per_minute: f64) -> Vec<f64> {
        let day_span = self.day.span();
        let day_px = day_span * px_per_minute;
        if day_px >= MIN_DAY_PX_FOR_LINES {
            return self.boundaries();
        }
        (0..self.days.len())
            .filter(|k| self.lead + k > 0 && self.labelled(*k, day_px))
            .map(|k| (self.lead + k) as f64 * day_span)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use kunlun_client::MarketState;

    use super::*;

    /// 2026-11-02 (a Monday) 09:30 Shanghai.
    const OPEN: i64 = 1_793_583_000_000_000;
    const MIN: i64 = 60_000_000;
    const DAY_US: i64 = 1_440 * MIN;
    const DAY: u32 = 20_261_102;

    fn px(m: i64) -> Price {
        Price::new(m, 2).unwrap()
    }

    fn bar(end_min: i64, close: i64, is_final: bool) -> BarItem {
        BarItem {
            bar_end_us: OPEN + end_min * MIN,
            open: px(170_000),
            high: px(close.max(170_000)),
            low: px(close.min(170_000)),
            close: px(close),
            volume: 100,
            is_final,
        }
    }

    /// A bar ending `end_min` minutes after 09:30 of the day `days` days after 2026-11-02.
    fn bar_on(days: i64, end_min: i64, close: i64, is_final: bool) -> BarItem {
        BarItem {
            bar_end_us: OPEN + days * DAY_US + end_min * MIN,
            ..bar(end_min, close, is_final)
        }
    }

    /// A pushed value of trading day `day` made of `b`.
    fn value(day: u32, b: BarItem) -> MarketData {
        MarketData {
            market: Market::CnA,
            symbol: "600519".into(),
            trading_day: day,
            period_s: 300,
            bar_end_us: b.bar_end_us,
            open: b.open,
            high: b.high,
            low: b.low,
            close: b.close,
            volume: b.volume,
            is_final: b.is_final,
            prev_close: Some(px(169_000)),
            fresh_until_us: 0,
            state: MarketState::Open.as_u8(),
        }
    }

    fn data(day: u32, end_min: i64, close: i64, is_final: bool) -> MarketData {
        value(day, bar(end_min, close, is_final))
    }

    fn collection(bars: Vec<BarItem>) -> BarsCollection {
        BarsCollection {
            bars,
            pages: 1,
            end: BarsEnd::Complete,
            result: 0,
            reject_code: 0,
            next_cursor_us: 0,
        }
    }

    fn one_day(symbol: &str, day: u32) -> LoadRequest {
        LoadRequest {
            symbol: symbol.into(),
            day,
            days: 1,
            warmup: 0,
        }
    }

    /// The load of a chart viewing one day without warm-up days: three days, the day's margin
    /// included.
    fn bare(symbol: &str, day: u32) -> LoadRequest {
        LoadRequest {
            symbol: symbol.into(),
            day,
            days: 3,
            warmup: 0,
        }
    }

    #[test]
    fn the_axis_joins_the_two_sessions() {
        let axis = TradingAxis::cna();
        assert_eq!(axis.segments(), &[(570, 690), (780, 900)]);
        assert_eq!(axis.span(), 240.0);
        assert_eq!(axis.position(570.0), Some(0.0));
        assert_eq!(axis.position(690.0), Some(120.0));
        assert_eq!(axis.position(720.0), None, "12:00 is in the break");
        assert_eq!(axis.position(780.0), Some(120.0), "13:00 touches 11:30");
        assert_eq!(axis.position(900.0), Some(240.0));
        // The 09:35 bar is centred at 09:32:30; 11:30 is the last morning bar, 13:05 the first
        // afternoon bar right after it; a bar ending at 13:00 would lie in the break.
        assert_eq!(axis.bar_center(OPEN + 5 * MIN), Some(2.5));
        assert_eq!(axis.bar_center(OPEN + 120 * MIN), Some(117.5));
        assert_eq!(axis.bar_center(OPEN + 215 * MIN), Some(122.5));
        assert_eq!(axis.bar_center(OPEN + 330 * MIN), Some(237.5));
        assert_eq!(axis.bar_center(OPEN + 210 * MIN), None);
        assert_eq!(axis.bar_center(OPEN), None);
        let labels = axis.labels();
        let labels: Vec<(f64, &str, Anchor)> = labels.iter().map(|l| (l.pos, l.text.as_str(), l.anchor)).collect();
        assert_eq!(
            labels,
            vec![
                (0.0, "09:30", Anchor::Start),
                (60.0, "10:30", Anchor::Middle),
                (120.0, "11:30/13:00", Anchor::Middle),
                (180.0, "14:00", Anchor::Middle),
                (240.0, "15:00", Anchor::End)
            ]
        );
        assert_eq!(axis.day_range(DAY), Some((OPEN, OPEN + 330 * MIN)));
        assert_eq!(axis.day_range(20_261_399), None);
    }

    #[test]
    fn a_height_on_the_plot_is_a_price_rounded_to_the_tick() {
        // A plot from y 100 to 300 showing 1690.00 to 1710.00.
        let at = |y: f32| value_at(y, 100.0, 300.0, 1690.0, 1710.0);
        assert_eq!(
            (at(300.0), at(200.0), at(100.0), at(150.0)),
            (1690.0, 1700.0, 1710.0, 1705.0)
        );
        assert_eq!((at(50.0), at(350.0)), (1710.0, 1690.0), "kept inside the plot");
        assert_eq!(value_at(5.0, 5.0, 5.0, 1.0, 2.0), 1.0, "a plot without height");
        assert_eq!(tick_price(1700.125, 2), Price::new(170_013, 2), "half a tick rounds up");
        assert_eq!(tick_price(1700.124, 2), Price::new(170_012, 2));
        assert_eq!(tick_price(1699.996, 2), Price::new(170_000, 2));
        assert_eq!(tick_price(0.004, 2), Price::new(1, 2), "at least one tick");
        assert_eq!(tick_price(-3.0, 2), Price::new(1, 2), "never below one tick");
        assert_eq!((tick_price(f64::NAN, 2), tick_price(f64::INFINITY, 2)), (None, None));
    }

    #[test]
    fn days_are_shanghai_dates() {
        assert_eq!(cna_today(OPEN as u64), DAY);
        // 16:30 UTC is already the next day in Shanghai.
        assert_eq!(cna_today((OPEN + 15 * 60 * MIN) as u64), 20_261_103);
        assert_eq!(day_text(DAY), "2026-11-02");
        assert_eq!(day_number(day_date(DAY).unwrap()), DAY);
        assert_eq!(bar_day(OPEN + 330 * MIN), DAY);
        assert_eq!(bar_day(OPEN - 3 * DAY_US + 5 * MIN), 20_261_030);
        assert_eq!(month_day(DAY), "11/2");
        assert_eq!(month_day(20_261_028), "10/28");
        assert_eq!(
            (weekday_index(DAY), weekday_index(20_261_028), weekday_index(20_261_101)),
            (Some(0), Some(2), Some(6))
        );
        assert_eq!(weekday_index(20_261_399), None);
        let req = one_day("600519", DAY).bars_request().unwrap();
        assert_eq!(
            (
                req.from_us,
                req.to_us,
                req.include_forming,
                req.limit,
                req.symbol.as_str()
            ),
            (OPEN, OPEN + 330 * MIN, true, 0, "600519")
        );
    }

    #[test]
    fn the_day_closes_with_its_final_closing_bar() {
        assert!(!day_closed(&[]));
        assert!(
            !day_closed(&[bar(325, 170_100, true), bar(330, 170_200, false)]),
            "the 15:00 bar still forming"
        );
        assert!(
            !day_closed(&[bar(320, 170_100, true), bar(325, 170_200, true)]),
            "a final 14:55 bar as the newest"
        );
        assert!(
            !day_closed(&[bar(115, 170_100, true), bar(120, 170_200, true)]),
            "the end of the morning session"
        );
        assert!(
            day_closed(&[bar(325, 170_100, true), bar(330, 170_200, true)]),
            "the final 15:00 bar"
        );
        assert!(day_closed(&[bar(330, 170_200, true)]), "the closing bar alone");
        // The next trading day's first bar opens the day again, forming or final; a Friday's
        // close holds over the weekend (only a later bar ends it).
        assert!(
            !day_closed(&[bar(330, 170_200, true), bar_on(1, 5, 170_300, false)]),
            "next day's 09:35 bar forming"
        );
        assert!(
            !day_closed(&[bar(330, 170_200, true), bar_on(1, 5, 170_300, true)]),
            "next day's 09:35 bar final"
        );
        assert!(
            day_closed(&[bar_on(-3, 325, 170_100, true), bar_on(-3, 330, 170_200, true)]),
            "Friday's close"
        );
    }

    #[test]
    fn trading_weekdays_are_counted_back_over_weekends() {
        assert_eq!(weekdays_back(DAY, 0), Some(DAY));
        assert_eq!(weekdays_back(DAY, 1), Some(20_261_030), "Monday back to Friday");
        assert_eq!(weekdays_back(20_261_103, 1), Some(DAY));
        assert_eq!(weekdays_back(20_261_101, 1), Some(20_261_030), "from a Sunday");
        assert_eq!(weekdays_back(DAY, 5), Some(20_261_026));
        assert_eq!(weekdays_back(DAY, 11), Some(20_261_016));
        assert_eq!(weekdays_back(20_261_399, 1), None);
        assert_eq!(
            (warmup_days(0), warmup_days(1), warmup_days(89), warmup_days(97)),
            (2, 2, 2, 2)
        );
        assert_eq!(
            (warmup_days(98), warmup_days(500), warmup_days(usize::MAX)),
            (3, 11, u8::MAX)
        );
        assert_eq!(TradingAxis::cna().bar_ends(DAY).len(), BARS_PER_DAY);
    }

    #[test]
    fn a_load_of_several_days_starts_before_the_warm_up_and_a_week_of_slack() {
        let req = |days: u8, warmup: u8| {
            LoadRequest {
                symbol: "600519".into(),
                day: DAY,
                days,
                warmup,
            }
            .bars_request()
            .unwrap()
        };
        // 5 shown + 2 warm-up − 1 + 5 slack = 11 weekdays before Monday 2026-11-02: Friday 10-16.
        let r = req(5, 2);
        assert_eq!(
            (r.from_us, r.to_us, r.include_forming, r.limit),
            (OPEN - 17 * DAY_US, OPEN + 330 * MIN, true, BARS_MAX_LIMIT)
        );
        // 7 weekdays back from Monday: Thursday 10-22, over one weekend.
        assert_eq!(req(1, 2).from_us, OPEN - 11 * DAY_US);
        assert_eq!(req(3, 0).from_us, OPEN - 11 * DAY_US);
        // One day without warm-up is the day's own sessions, with the gateway's page size.
        assert_eq!((req(1, 0).from_us, req(1, 0).limit), (OPEN, 0));
        assert_eq!(req(0, 0), req(1, 0), "0 days count as 1");
        assert_eq!(
            LoadRequest {
                symbol: "600519".into(),
                day: 20_261_399,
                days: 5,
                warmup: 2
            }
            .bars_request(),
            None
        );
        // Pages: one day and a week fit in one page of 900 bars, with one page more.
        let load = |days: u8, warmup: u8| LoadRequest {
            symbol: "600519".into(),
            day: DAY,
            days,
            warmup,
        };
        assert_eq!((load(1, 0).weekdays(), load(1, 0).max_pages()), (1, 2));
        assert_eq!((load(5, 2).weekdays(), load(5, 2).max_pages()), (12, 2));
        // 250 days after 2 warm-up days: 30 weekdays of slack, 282 weekdays of 48 bars in 16
        // pages, and one more.
        let year = load(250, 2);
        assert_eq!((holiday_slack(252), year.weekdays(), year.max_pages()), (30, 282, 17));
        let first = weekdays_back(DAY, 281).unwrap();
        assert_eq!(
            year.bars_request().unwrap().from_us,
            TradingAxis::cna().day_range(first).unwrap().0
        );
        assert_eq!(
            first, 20_251_003,
            "282 weekdays up to Monday 2026-11-02 start on Friday 2025-10-03"
        );
    }

    #[test]
    fn several_days_sit_back_to_back_without_gaps() {
        // Tuesday 10-27 to Monday 11-02: the weekend takes no room.
        let days = vec![20_261_102, 20_261_027, 20_261_028, 20_261_029, 20_261_030, 20_261_030];
        let axis = DaysAxis::new(days);
        assert_eq!(
            axis.days(),
            &[20_261_027, 20_261_028, 20_261_029, 20_261_030, 20_261_102]
        );
        assert_eq!((axis.day_span(), axis.span()), (240.0, 1200.0));
        let at = |days: i64, end_min: i64| axis.bar_center(OPEN + days * DAY_US + end_min * MIN);
        assert_eq!(at(-6, 5), Some(2.5), "the first day's 09:35");
        assert_eq!(at(-6, 330), Some(237.5));
        assert_eq!(at(-5, 5), Some(242.5), "the next day's 09:35 right after the 15:00 bar");
        assert_eq!(
            at(-3, 215),
            Some(3.0 * 240.0 + 122.5),
            "Friday's 13:05 right after its 11:30"
        );
        assert_eq!(at(0, 5), Some(962.5), "Monday follows Friday");
        assert_eq!(at(0, 330), Some(1197.5));
        assert_eq!(at(-7, 5), None, "a warm-up day is not on the axis");
        assert_eq!(at(1, 5), None);
        assert_eq!(at(0, 210), None, "13:00 lies in the break");
        assert_eq!(axis.boundaries(), vec![240.0, 480.0, 720.0, 960.0]);
        assert_eq!(axis.day_extent(20_261_102), Some((960.0, 1200.0)));
        assert_eq!(axis.day_extent(20_261_027), Some((0.0, 240.0)));
        assert_eq!(axis.day_extent(20_261_031), None);

        // 240 px a day: dates only.
        let texts = |px: f64| {
            axis.labels(px)
                .into_iter()
                .map(|l| (l.pos, l.text, l.anchor))
                .collect::<Vec<_>>()
        };
        let dates: Vec<(f64, String, Anchor)> = [
            (0.0, "10/27"),
            (240.0, "10/28"),
            (480.0, "10/29"),
            (720.0, "10/30"),
            (960.0, "11/2"),
        ]
        .iter()
        .map(|(p, t)| (*p, t.to_string(), Anchor::Start))
        .collect();
        assert_eq!(texts(1.0), dates);
        assert_eq!(texts(479.0 / 240.0), dates);
        // Tuesday to Friday, then Monday.
        let weekdays: Vec<Option<usize>> = axis.labels(1.0).iter().map(|l| l.weekday).collect();
        assert_eq!(weekdays, vec![Some(1), Some(2), Some(3), Some(4), Some(0)]);
        // 480 px a day: the times inside each day too, and the close of the last.
        let wide = texts(2.0);
        assert_eq!(wide.len(), 5 * 4 + 1);
        assert_eq!(
            wide[..5].to_vec(),
            vec![
                (0.0, "10/27".to_string(), Anchor::Start),
                (60.0, "10:30".to_string(), Anchor::Middle),
                (120.0, "11:30/13:00".to_string(), Anchor::Middle),
                (180.0, "14:00".to_string(), Anchor::Middle),
                (240.0, "10/28".to_string(), Anchor::Start)
            ]
        );
        assert!(axis
            .labels(2.0)
            .iter()
            .filter(|l| l.anchor != Anchor::Start)
            .all(|l| l.weekday.is_none()));
        assert_eq!(wide.last(), Some(&(1200.0, "15:00".to_string(), Anchor::End)));
    }

    #[test]
    fn one_day_is_the_axis_of_a_trading_day() {
        let day = TradingAxis::cna();
        let axis = DaysAxis::new(vec![DAY]);
        assert_eq!(axis.span(), day.span());
        assert_eq!(axis.labels(1.0), day.labels());
        assert_eq!(axis.labels(10.0), day.labels());
        assert!(axis.boundaries().is_empty());
        for end in TradingAxis::cna().bar_ends(DAY) {
            assert_eq!(axis.bar_center(end), day.bar_center(end));
        }
        assert_eq!(axis.bar_center(OPEN - DAY_US + 5 * MIN), None, "another day");
        let none = DaysAxis::new(vec![]);
        assert_eq!(
            (none.span(), none.labels(1.0), none.bar_center(OPEN + 5 * MIN)),
            (240.0, day.labels(), None)
        );
    }

    /// Time of the tests' clock, `s` seconds in.
    fn at(s: u64) -> u64 {
        1_793_583_000_000_000 + s * 1_000_000
    }

    /// `(minutes after 09:30, close mantissa, complete)` of every bar from DAY on.
    fn ends(c: &ChartState) -> Vec<(i64, i64, bool)> {
        c.bars
            .iter()
            .filter(|b| bar_day(b.bar_end_us) >= DAY)
            .map(|b| ((b.bar_end_us - OPEN) / MIN, b.close.mantissa, b.is_final))
            .collect()
    }

    /// `bars` after a complete 15:00 bar on each of the `n` trading days before DAY, so that a
    /// load of the window of one day viewed (three dates) is not short.
    fn earlier(n: usize, mut bars: Vec<BarItem>) -> Vec<BarItem> {
        let mut out: Vec<BarItem> = [-3, -4, -5, -6, -7][..n]
            .iter()
            .rev()
            .map(|d| bar_on(*d, 330, 170_000, true))
            .collect();
        out.append(&mut bars);
        out
    }

    #[test]
    fn loaded_bars_and_pushed_values_make_one_day() {
        let mut c = ChartState::default();
        assert_eq!(c.follow(None, DAY, at(0)), None);
        assert!(matches!(c.load, ChartLoad::Idle));
        let req = c.follow(Some("600519".into()), DAY, at(0)).unwrap();
        assert_eq!(req, bare("600519", DAY));
        assert!(matches!(c.load, ChartLoad::Loading));

        // A value pushed during the load is drawn at once and wins over the loaded bar.
        assert_eq!(c.on_data(&data(DAY, 15, 171_000, false), at(1)), None);
        assert_eq!(ends(&c), vec![(15, 171_000, false)]);
        let other = bare("600519", 20_261_030);
        assert!(
            !c.on_loaded(&other, Ok(collection(vec![])), at(2)),
            "a load the chart no longer waits for"
        );
        assert!(c.on_loaded(
            &req,
            Ok(collection(earlier(
                2,
                vec![bar(5, 170_500, true), bar(10, 170_800, true), bar(15, 170_900, false)]
            ))),
            at(2)
        ));
        assert!(matches!(c.load, ChartLoad::Ready));
        assert_eq!(
            ends(&c),
            vec![(5, 170_500, true), (10, 170_800, true), (15, 171_000, false)]
        );
        assert_eq!(
            (c.shown_days(), c.first_shown()),
            (&[20_261_029, 20_261_030, DAY][..], 0)
        );
        assert_eq!(c.prev_close, Some(px(169_000)));
        assert_eq!(
            (c.retry_in(at(2)), c.due(at(999))),
            (None, None),
            "nothing more to load"
        );

        // Later values complete the forming bar and open the next; a late forming value never
        // replaces a complete bar; another symbol's values are ignored.
        c.on_data(&data(DAY, 15, 171_100, true), at(3));
        c.on_data(&data(DAY, 20, 171_200, false), at(3));
        c.on_data(&data(DAY, 15, 170_000, false), at(3));
        let mut foreign = data(DAY, 25, 1, false);
        foreign.symbol = "000001".into();
        assert_eq!(c.on_data(&foreign, at(3)), None);
        assert_eq!(
            ends(&c),
            vec![
                (5, 170_500, true),
                (10, 170_800, true),
                (15, 171_100, true),
                (20, 171_200, false)
            ]
        );
        assert_eq!(c.retry_at_us, None, "no bar is missing");

        // A value of the next trading day moves the chart there and loads it; the bars stay
        // while it loads, the previous day still being on the axis.
        let next = c
            .on_data(&value(20_261_103, bar_on(1, 5, 172_000, false)), at(4))
            .unwrap();
        assert_eq!(next, bare("600519", 20_261_103));
        assert!(matches!(c.load, ChartLoad::Loading));
        assert_eq!(ends(&c).len(), 5, "the day's four bars and the value of the next day");
        assert_eq!(c.shown_days(), &[20_261_029, 20_261_030, DAY, 20_261_103]);
        assert_eq!(
            c.visible_days(),
            vec![DAY, 20_261_103],
            "a day back from 12 bars after 09:35 reaches into the day before"
        );
        // A load without bars keeps the values pushed since the last successful load.
        assert!(c.on_loaded(&next, Ok(collection(vec![])), at(5)));
        assert_eq!(
            ends(&c),
            vec![(15, 171_100, true), (20, 171_200, false), (1_440 + 5, 172_000, false)]
        );

        // A reload loads the same days and keeps the bars until it answers.
        let again = c.reload(at(6)).unwrap();
        assert_eq!(again, next);
        assert_eq!(c.bars.len(), 3);
    }

    #[test]
    fn failed_loads_keep_the_reason_and_still_take_values() {
        let mut c = ChartState::default();
        let req = c.follow(Some("600519".into()), DAY, at(0)).unwrap();
        let failed = BarsCollection {
            end: BarsEnd::Failed,
            result: 4,
            reject_code: 4004,
            ..collection(vec![])
        };
        assert!(c.on_loaded(&req, Ok(failed), at(1)));
        assert!(matches!(
            c.load,
            ChartLoad::Failed(LoadFailure::Result {
                result: 4,
                reject_code: 4004
            })
        ));
        let ChartLoad::Failed(failure) = &c.load else {
            unreachable!()
        };
        assert_eq!(
            failure.log_text(),
            "result=4 reject=4004",
            "the reason goes to the system log"
        );
        c.on_data(&data(DAY, 5, 170_100, false), at(2));
        assert_eq!(c.bars.len(), 1);

        let req = c.reload(at(3)).unwrap();
        assert!(c.on_loaded(&req, Err(ClientError::Closed), at(3)));
        assert!(matches!(
            c.load,
            ChartLoad::Failed(LoadFailure::Error(ClientError::Closed))
        ));
        let ChartLoad::Failed(failure) = &c.load else {
            unreachable!()
        };
        assert_eq!(failure.log_text(), format!("err=\"{}\"", ClientError::Closed));
        assert_eq!((c.failures, c.bars.len()), (2, 1), "the pushed bar stays");
        let req = c.reload(at(4)).unwrap();
        let cancelled = BarsCollection {
            end: BarsEnd::Cancelled,
            ..collection(vec![])
        };
        assert!(
            !c.on_loaded(&req, Ok(cancelled), at(4)),
            "a cancelled load changes nothing"
        );
        assert!(matches!(c.load, ChartLoad::Loading));
    }

    #[test]
    fn retries_back_off_from_one_second_by_1_3_times_up_to_the_interval() {
        let c = ChartState::with_retry(60_000_000);
        let delays: Vec<u64> = (1..=18).map(|n| c.retry_delay_us(n)).collect();
        assert_eq!(
            delays,
            [
                1_000_000, 1_300_000, 1_690_000, 2_197_000, 2_856_000, 3_712_000, 4_826_000, 6_274_000, 8_157_000,
                10_604_000, 13_785_000, 17_921_000, 23_298_000, 30_287_000, 39_373_000, 51_185_000, 60_000_000,
                60_000_000,
            ]
        );
        assert!(delays.windows(2).all(|w| w[0] <= w[1]), "never shorter than the last");
        assert_eq!(
            (c.retry_delay_us(0), c.retry_delay_us(1_000), c.retry_delay_us(u32::MAX)),
            (1_000_000, 60_000_000, 60_000_000)
        );
        // The interval caps the curve, also below its start.
        let short = ChartState::with_retry(5_000_000);
        assert_eq!(
            (1..=8).map(|n| short.retry_delay_us(n)).collect::<Vec<_>>(),
            [1_000_000, 1_300_000, 1_690_000, 2_197_000, 2_856_000, 3_712_000, 4_826_000, 5_000_000]
        );
        assert_eq!(ChartState::with_retry(400_000).retry_delay_us(1), 400_000);
    }

    #[test]
    fn a_failed_load_is_tried_again_with_a_growing_delay_until_it_succeeds() {
        let mut c = ChartState::with_retry(60_000_000);
        let req = c.follow(Some("600519".into()), DAY, at(0)).unwrap();
        let unavailable = || {
            Ok(BarsCollection {
                end: BarsEnd::Failed,
                result: 4,
                reject_code: 0,
                ..collection(vec![])
            })
        };
        assert!(c.on_loaded(&req, unavailable(), at(1)));
        assert_eq!(c.retry_in(at(1)), Some(1_000_000), "one second after the first failure");
        assert_eq!(c.retry_in(at(1) + 400_000), Some(600_000));
        assert_eq!(c.due(at(1) + 999_999), None, "not before the delay");
        let again = c.due(at(2)).unwrap();
        assert_eq!(again, req);
        assert_eq!((c.due(at(2)), c.retry_in(at(2))), (None, None), "one load at a time");
        assert!(c.on_loaded(&again, unavailable(), at(3)));
        assert_eq!(
            (c.failures, c.retry_at_us),
            (2, Some(at(3) + 1_300_000)),
            "1.3 times as long after the second"
        );
        let third = c.due(at(5)).unwrap();
        assert!(c.on_loaded(&third, unavailable(), at(5)));
        assert_eq!((c.failures, c.retry_at_us), (3, Some(at(5) + 1_690_000)));
        let fourth = c.due(at(7)).unwrap();
        assert!(c.on_loaded(
            &fourth,
            Ok(collection(earlier(2, vec![bar(5, 170_500, true)]))),
            at(123)
        ));
        assert!(matches!(c.load, ChartLoad::Ready));
        assert_eq!(
            (c.failures, c.retry_at_us, c.retry_in(at(500)), c.due(at(10_000))),
            (0, None, None, None),
            "no retry after a success"
        );

        // After a success the next failure waits one second again.
        let req = c.reload(at(150)).unwrap();
        assert!(c.on_loaded(&req, unavailable(), at(151)));
        assert_eq!((c.failures, c.retry_at_us), (1, Some(at(152))));

        // Another symbol drops the pending retry of the previous one.
        let req = c.follow(Some("000001".into()), DAY, at(200)).unwrap();
        assert!(c.on_loaded(&req, Err(ClientError::Closed), at(201)));
        assert_eq!(c.retry_at_us, Some(at(202)));
        assert!(c.follow(Some("600519".into()), DAY, at(202)).is_some());
        assert_eq!((c.failures, c.retry_at_us), (0, None));
        assert_eq!(ChartState::default().retry_us(), DEFAULT_RETRY_US);
    }

    #[test]
    fn a_load_merges_with_the_values_pushed_meanwhile() {
        let mut c = ChartState::default();
        let req = c.follow(Some("600519".into()), DAY, at(0)).unwrap();
        assert!(c.on_loaded(&req, Err(ClientError::Closed), at(1)));
        // Pushed while the store was away: 09:40 forming then complete, 09:45 forming.
        c.on_data(&data(DAY, 10, 170_700, false), at(2));
        c.on_data(&data(DAY, 10, 170_800, true), at(3));
        c.on_data(&data(DAY, 15, 170_900, false), at(4));
        let retry = c.due(at(61)).unwrap();
        assert_eq!(
            ends(&c),
            vec![(10, 170_800, true), (15, 170_900, false)],
            "shown while the retry runs"
        );
        // Pushed while the retry runs: the 09:45 bar moves on.
        c.on_data(&data(DAY, 15, 171_050, false), at(62));
        // The load has 09:35, 09:40 still forming (older than the push), and 09:45 older than the
        // value pushed during the load.
        let loaded = vec![bar(5, 170_500, true), bar(10, 170_750, false), bar(15, 171_000, false)];
        assert!(c.on_loaded(&retry, Ok(collection(loaded)), at(63)));
        assert_eq!(
            ends(&c),
            vec![(5, 170_500, true), (10, 170_800, true), (15, 171_050, false)]
        );
        // A later reload: values pushed before it only fill what the load lacks; the load's own
        // values win over them.
        c.on_data(&data(DAY, 20, 171_100, false), at(70));
        let reload = c.reload(at(71)).unwrap();
        let loaded = vec![
            bar(5, 170_500, true),
            bar(10, 170_800, true),
            bar(15, 171_060, true),
            bar(20, 171_150, false),
        ];
        assert!(c.on_loaded(&reload, Ok(collection(loaded)), at(72)));
        assert_eq!(
            ends(&c),
            vec![
                (5, 170_500, true),
                (10, 170_800, true),
                (15, 171_060, true),
                (20, 171_150, false)
            ]
        );
        let distinct: BTreeSet<i64> = c.bars.iter().map(|b| b.bar_end_us).collect();
        assert_eq!(distinct.len(), c.bars.len(), "one bar per end time");
    }

    #[test]
    fn a_short_load_is_tried_again_until_its_dates_stop_growing() {
        // A day viewed asks for three dates; at first the store has DAY's bars only.
        let mut c = ChartState::with_retry(2_000_000);
        let req = c.follow(Some("600519".into()), DAY, at(0)).unwrap();
        assert!(c.on_loaded(&req, Ok(collection(vec![bar(5, 170_500, true)])), at(1)));
        assert!(matches!(
            c.load,
            ChartLoad::Failed(LoadFailure::Short { dates: 1, window: 3 })
        ));
        assert_eq!(ends(&c), vec![(5, 170_500, true)], "its bars are drawn");
        assert_eq!((c.exhausted(), c.failures, c.retry_at_us), (Some(1), 1, Some(at(2))));
        let ChartLoad::Failed(failure) = &c.load else {
            unreachable!()
        };
        assert_eq!(failure.log_text(), "short dates=1 window=3");
        // The same date again: the backoff grows.
        let again = c.due(at(2)).unwrap();
        assert!(c.on_loaded(&again, Ok(collection(vec![bar(5, 170_500, true)])), at(2)));
        assert_eq!((c.failures, c.retry_at_us), (2, Some(at(2) + 1_300_000)));
        // Part of the history arrives: one more date starts the backoff again.
        let again = c.due(at(4)).unwrap();
        assert!(c.on_loaded(&again, Ok(collection(earlier(1, vec![bar(5, 170_500, true)]))), at(4)));
        assert_eq!((c.exhausted(), c.failures, c.retry_at_us), (Some(2), 1, Some(at(5))));
        // All of it: a success, nothing more to try.
        let again = c.due(at(5)).unwrap();
        assert!(c.on_loaded(&again, Ok(collection(earlier(2, vec![bar(5, 170_500, true)]))), at(5)));
        assert!(matches!(c.load, ChartLoad::Ready));
        assert_eq!((c.exhausted(), c.failures, c.retry_at_us), (None, 0, None));

        // A store that keeps two dates: tried again until a wait as long as the retry interval
        // (2 s here; 1, 1.3, 1.69, 2 s) brought nothing new, then no earlier data and no more tries.
        let mut c = ChartState::with_retry(2_000_000);
        let mut req = c.follow(Some("600519".into()), DAY, at(0)).unwrap();
        let two = || Ok(collection(earlier(1, vec![bar(5, 170_500, true)])));
        let mut now = at(1);
        for (failures, delay) in [(1, 1_000_000), (2, 1_300_000), (3, 1_690_000), (4, 2_000_000)] {
            assert!(c.on_loaded(&req, two(), now));
            assert!(matches!(
                c.load,
                ChartLoad::Failed(LoadFailure::Short { dates: 2, window: 3 })
            ));
            assert_eq!((c.failures, c.retry_at_us), (failures, Some(now + delay)));
            now += delay;
            req = c.due(now).unwrap();
        }
        assert!(c.on_loaded(&req, two(), now));
        assert!(matches!(c.load, ChartLoad::Ready));
        assert_eq!(
            (c.exhausted(), c.failures, c.retry_at_us, c.due(now + 3_600_000_000)),
            (Some(2), 0, None, None)
        );
        // Another symbol forgets it.
        c.follow(Some("000001".into()), DAY, now);
        assert_eq!((c.exhausted(), c.failures), (None, 0));
    }

    #[test]
    fn a_short_load_after_the_history_is_in_is_the_store_depth() {
        // Five days viewed: nine dates asked for, ten in the store, so the history is in.
        let mut c = ChartState::with_retry(60_000_000).with_view(5.0, 2);
        let req = c.follow(Some("600519".into()), DAY, at(0)).unwrap();
        assert!(c.on_loaded(
            &req,
            Ok(collection(two_a_day(&[-13, -12, -11, -10, -7, -6, -5, -4, -3, 0]))),
            at(1)
        ));
        assert!(matches!(c.load, ChartLoad::Ready));
        // Twenty days viewed ask for 26 dates; the store keeps 14: that is its depth, at once.
        let fourteen = || {
            Ok(collection(two_a_day(&[
                -19, -18, -17, -14, -13, -12, -11, -10, -7, -6, -5, -4, -3, 0,
            ])))
        };
        c.set_viewport(c.viewport().set_span(20.0), at(10));
        let wider = c.extend(at(10) + WINDOW_DEBOUNCE_US).unwrap();
        assert_eq!((wider.days, wider.warmup), (24, 2));
        let loaded_at = at(11);
        assert!(c.on_loaded(&wider, fourteen(), loaded_at));
        assert!(matches!(c.load, ChartLoad::Ready), "not tried again like a failure");
        assert_eq!(
            (c.exhausted(), c.failures, c.wants_more(), c.extend_in(at(99))),
            (Some(14), 0, false, None)
        );
        // Checked once more, quietly, one retry interval later.
        assert_eq!(c.retry_at_us, Some(loaded_at + 60_000_000));
        assert_eq!(c.due(loaded_at + 59_999_999), None);
        let check = c.due(loaded_at + 60_000_000).unwrap();
        assert_eq!(check, wider);
        assert_eq!(c.failures, 0, "the check is no failure");
        assert!(c.on_loaded(&check, fourteen(), loaded_at + 60_100_000));
        assert_eq!(
            (c.exhausted(), c.retry_at_us, c.due(loaded_at + 3_600_000_000)),
            (Some(14), None, None),
            "the same dates end it"
        );

        // A check that finds more dates takes them and checks once more.
        let mut c = ChartState::with_retry(60_000_000).with_view(5.0, 2);
        let req = c.follow(Some("600519".into()), DAY, at(0)).unwrap();
        assert!(c.on_loaded(
            &req,
            Ok(collection(two_a_day(&[-13, -12, -11, -10, -7, -6, -5, -4, -3, 0]))),
            at(1)
        ));
        c.set_viewport(c.viewport().set_span(20.0), at(10));
        let wider = c.extend(at(10) + WINDOW_DEBOUNCE_US).unwrap();
        assert!(c.on_loaded(&wider, fourteen(), at(11)));
        let check = c.due(at(71)).unwrap();
        let sixteen = || {
            Ok(collection(two_a_day(&[
                -21, -20, -19, -18, -17, -14, -13, -12, -11, -10, -7, -6, -5, -4, -3, 0,
            ])))
        };
        assert!(c.on_loaded(&check, sixteen(), at(72)));
        assert_eq!(
            (c.exhausted(), c.retry_at_us, c.shown_days().len()),
            (Some(16), Some(at(132)), 16)
        );
        let check = c.due(at(132)).unwrap();
        assert!(c.on_loaded(&check, sixteen(), at(133)));
        assert_eq!((c.exhausted(), c.retry_at_us), (Some(16), None));

        // The next trading day keeps knowing that the history is in: its short window is the
        // depth again, checked once.
        let next = c
            .on_data(&value(20_261_103, bar_on(1, 5, 170_400, false)), at(200))
            .unwrap();
        let mut seventeen = two_a_day(&[-21, -20, -19, -18, -17, -14, -13, -12, -11, -10, -7, -6, -5, -4, -3, 0]);
        seventeen.push(bar_on(1, 5, 170_400, false));
        assert!(c.on_loaded(&next, Ok(collection(seventeen)), at(201)));
        assert!(matches!(c.load, ChartLoad::Ready));
        assert_eq!((c.exhausted(), c.retry_at_us), (Some(17), Some(at(261))));
        // Another symbol has to show its history again: a short first load is tried again.
        let other = c.follow(Some("000001".into()), DAY, at(300)).unwrap();
        assert!(c.on_loaded(&other, fourteen(), at(301)));
        assert!(matches!(
            c.load,
            ChartLoad::Failed(LoadFailure::Short { dates: 14, window: 26 })
        ));
    }

    #[test]
    fn missing_bars_schedule_a_reload_at_the_interval() {
        let mut c = ChartState::with_retry(60_000_000);
        let req = c.follow(Some("600519".into()), DAY, at(0)).unwrap();
        assert!(c.on_loaded(
            &req,
            Ok(collection(earlier(
                2,
                vec![bar(5, 170_500, true), bar(10, 170_800, true)]
            ))),
            at(1)
        ));
        // 09:45 follows 09:40: nothing missing.
        assert_eq!(c.on_data(&data(DAY, 15, 170_900, false), at(10)), None);
        assert_eq!(c.retry_at_us, None);
        // 09:55 leaves 09:50 missing: the reload waits for the interval after the last load.
        assert_eq!(c.on_data(&data(DAY, 25, 171_000, false), at(20)), None);
        assert_eq!(c.retry_at_us, Some(at(60)));
        assert_eq!(c.retry_in(at(20)), Some(40_000_000));
        assert_eq!(c.due(at(59)), None);
        let reload = c.due(at(60)).unwrap();
        assert_eq!(reload, req);
        assert!(c.on_loaded(
            &reload,
            Ok(collection(earlier(
                2,
                vec![
                    bar(5, 170_500, true),
                    bar(10, 170_800, true),
                    bar(15, 170_950, true),
                    bar(20, 170_990, true)
                ]
            ))),
            at(61)
        ));
        assert_eq!(ends(&c).len(), 5);
        // Long after the last load, a gap reloads at once.
        let now = c.on_data(&data(DAY, 40, 171_200, false), at(200));
        assert_eq!(now, Some(req));
        assert!(matches!(c.load, ChartLoad::Loading));
        // A day that loaded empty: the first pushed value after the session start shows the gap.
        let mut empty = ChartState::default();
        let req = empty.follow(Some("600519".into()), DAY, at(0)).unwrap();
        assert!(empty.on_loaded(&req, Ok(collection(earlier(3, vec![]))), at(1)));
        assert_eq!(empty.on_data(&data(DAY, 5, 170_100, false), at(2)), None);
        assert_eq!(empty.retry_at_us, None, "09:35 is the first bar of the day");
        let mut late = ChartState::default();
        let req = late.follow(Some("600519".into()), DAY, at(0)).unwrap();
        assert!(late.on_loaded(&req, Ok(collection(earlier(3, vec![]))), at(1)));
        late.on_data(&data(DAY, 35, 171_000, false), at(2));
        assert_eq!(late.retry_at_us, Some(at(60)), "09:35 ... 10:00 are missing");
        // The afternoon's first bar follows the morning's last one.
        let mut lunch = ChartState::default();
        let req = lunch.follow(Some("600519".into()), DAY, at(0)).unwrap();
        assert!(lunch.on_loaded(&req, Ok(collection(earlier(2, vec![bar(120, 170_500, true)]))), at(1)));
        lunch.on_data(&data(DAY, 215, 170_600, false), at(2));
        assert_eq!(lunch.retry_at_us, None, "11:30 then 13:05");
        assert_eq!(TradingAxis::cna().bar_ends(DAY)[24], OPEN + 215 * MIN);
    }

    /// 09:35 and 15:00 of each day `days` days after 2026-11-02.
    fn two_a_day(days: &[i64]) -> Vec<BarItem> {
        days.iter()
            .flat_map(|d| [bar_on(*d, 5, 170_100, true), bar_on(*d, 330, 170_200, true)])
            .collect()
    }

    /// Distinct dates of the chart's bars.
    fn dates(c: &ChartState) -> Vec<u32> {
        c.bars
            .iter()
            .map(|b| bar_day(b.bar_end_us))
            .collect::<BTreeSet<u32>>()
            .into_iter()
            .collect()
    }

    #[test]
    fn a_load_keeps_the_last_days_and_shows_the_newest() {
        // A view of one day loads three days after two warm-up days.
        let mut c = ChartState::default().with_view(1.0, 2);
        assert_eq!((c.days(), c.warmup()), (3, 2));
        let rev = c.rev();
        let req = c.follow(Some("600519".into()), DAY, at(0)).unwrap();
        assert_eq!(
            req,
            LoadRequest {
                symbol: "600519".into(),
                day: DAY,
                days: 3,
                warmup: 2
            }
        );
        assert!(c.rev() > rev);
        assert_eq!(c.shown_days(), &[DAY], "the chart's day before any bar");

        // Seven dates load; the last five stay: two warm-up days, then three shown.
        let rev = c.rev();
        assert!(c.on_loaded(&req, Ok(collection(two_a_day(&[-10, -7, -6, -5, -4, -3, 0]))), at(1)));
        assert!(c.rev() > rev);
        assert_eq!(dates(&c), vec![20_261_027, 20_261_028, 20_261_029, 20_261_030, DAY]);
        assert_eq!(c.shown_days(), &[20_261_029, 20_261_030, DAY]);
        assert_eq!(c.first_shown(), 4, "the first bar of 10-29");
        assert_eq!(bar_day(c.bars[c.first_shown()].bar_end_us), 20_261_029);

        // A pushed value adds to the last day; missing bars are looked for on that day only.
        let rev = c.rev();
        assert_eq!(c.on_data(&value(DAY, bar_on(0, 10, 170_300, false)), at(2)), None);
        assert!(c.rev() > rev);
        assert_eq!(
            c.retry_at_us, None,
            "09:40 follows 09:35; the earlier days' gaps do not count"
        );
        c.on_data(&value(DAY, bar_on(0, 20, 170_300, false)), at(3));
        assert_eq!(c.retry_at_us, Some(at(60)), "09:45 is missing");

        // The next trading day moves the window: the bars stay while it loads, every date but
        // the two warm-up days shown.
        let rev = c.rev();
        let next = c
            .on_data(&value(20_261_103, bar_on(1, 5, 170_400, false)), at(4))
            .unwrap();
        assert!(c.rev() > rev);
        assert_eq!(
            next,
            LoadRequest {
                symbol: "600519".into(),
                day: 20_261_103,
                days: 3,
                warmup: 2
            }
        );
        assert_eq!(c.shown_days(), &[20_261_029, 20_261_030, DAY, 20_261_103]);
        assert_eq!(c.first_shown(), 4);
        assert_eq!(c.bars.len(), 13, "ten loaded, three pushed");
        let loaded = two_a_day(&[-6, -5, -4, -3, 0]);
        assert!(c.on_loaded(&next, Ok(collection(loaded)), at(5)));
        assert_eq!(
            dates(&c),
            vec![20_261_028, 20_261_029, 20_261_030, DAY, 20_261_103],
            "10-27 is dropped"
        );
        assert_eq!(
            (c.shown_days(), c.first_shown()),
            (&[20_261_030, DAY, 20_261_103][..], 4)
        );
        assert!(
            c.bars.iter().any(|b| b.bar_end_us == OPEN + 10 * MIN),
            "pushed values fill what the load lacks"
        );
        assert_eq!(c.bars.last().map(|b| b.bar_end_us), Some(OPEN + DAY_US + 5 * MIN));
    }

    #[test]
    fn days_without_bars_take_no_room() {
        // The chart's day on a Saturday is not shown; Friday's and Thursday's bars are.
        let mut c = ChartState::default().with_view(3.0, 0);
        let req = c.follow(Some("600519".into()), 20_261_031, at(0)).unwrap();
        assert_eq!(c.shown_days(), &[] as &[u32]);
        assert!(c.on_loaded(&req, Ok(collection(two_a_day(&[-4, -3]))), at(1)));
        assert_eq!((c.shown_days(), c.first_shown()), (&[20_261_029, 20_261_030][..], 0));
        // A trading weekday without bars yet is shown after the days that have them; the oldest
        // of four dates is the warm-up day of a three-day window.
        let mut c = ChartState::default().with_view(1.0, 1);
        let req = c.follow(Some("600519".into()), DAY, at(0)).unwrap();
        assert!(c.on_loaded(&req, Ok(collection(two_a_day(&[-5, -4, -3]))), at(1)));
        assert_eq!(dates(&c), vec![20_261_028, 20_261_029, 20_261_030]);
        assert_eq!(
            (c.shown_days(), c.first_shown()),
            (&[20_261_029, 20_261_030, DAY][..], 2)
        );
    }

    #[test]
    fn the_viewport_loads_a_larger_window_once_it_settles_and_never_a_smaller_one() {
        let mut c = ChartState::default().with_view(5.0, 2);
        assert_eq!(
            (c.days(), c.warmup(), c.needed_days()),
            (7, 2, 5),
            "five days and their margin"
        );
        // Without a symbol nothing loads.
        c.set_viewport(c.viewport().set_span(20.0), at(0));
        assert_eq!(
            (c.wants_more(), c.extend_in(at(0)), c.extend(at(9))),
            (false, None, None)
        );
        c.set_viewport(c.viewport().set_span(5.0), at(0));
        let req = c.follow(Some("600519".into()), DAY, at(0)).unwrap();
        assert_eq!(
            req,
            LoadRequest {
                symbol: "600519".into(),
                day: DAY,
                days: 7,
                warmup: 2
            }
        );
        assert!(c.on_loaded(
            &req,
            Ok(collection(two_a_day(&[-13, -12, -11, -10, -7, -6, -5, -4, -3, 0]))),
            at(1)
        ));
        assert_eq!(
            (
                c.shown_days().len(),
                c.first_shown(),
                c.placeholder_days(),
                c.exhausted()
            ),
            (7, 4, 0, None)
        );
        assert_eq!(
            c.visible_days(),
            vec![20_261_027, 20_261_028, 20_261_029, 20_261_030, DAY]
        );

        // A day and a half back and half a day wider reaches seven days: loaded already.
        let rev = c.rev();
        c.set_viewport(c.viewport().pan_days(1.5).set_span(5.5), at(10));
        assert_eq!((c.needed_days(), c.wants_more(), c.extend_in(at(10))), (7, false, None));
        assert_eq!(c.rev(), rev, "the viewport alone changes nothing of the bars");
        assert_eq!(
            c.visible_days(),
            vec![20_261_023, 20_261_026, 20_261_027, 20_261_028, 20_261_029, 20_261_030]
        );

        // Further back: a larger window, loaded once the viewport stayed unchanged.
        c.set_viewport(c.viewport().pan_days(2.0), at(20));
        assert_eq!((c.needed_days(), c.placeholder_days(), c.wants_more()), (9, 2, true));
        assert_eq!(c.extend_in(at(20)), Some(WINDOW_DEBOUNCE_US));
        let moved = at(20) + 300_000;
        c.set_viewport(c.viewport().pan_days(0.5), moved);
        assert_eq!(c.needed_days(), 10);
        assert_eq!(
            (
                c.extend(moved + WINDOW_DEBOUNCE_US - 1),
                c.extend_in(moved + WINDOW_DEBOUNCE_US - 1)
            ),
            (None, Some(1)),
            "not before it settled"
        );
        let wider = c.extend(moved + WINDOW_DEBOUNCE_US).unwrap();
        assert_eq!(
            wider,
            LoadRequest {
                symbol: "600519".into(),
                day: DAY,
                days: 12,
                warmup: 2
            }
        );
        assert!(matches!(c.load, ChartLoad::Loading));
        assert!(c.rev() > rev);
        assert_eq!(
            (c.wants_more(), c.extend_in(at(99))),
            (false, None),
            "the load covers the viewport"
        );
        assert_eq!(
            (c.shown_days().len(), c.first_shown(), c.placeholder_days()),
            (9, 0, 1),
            "the warm-up days are shown while it loads"
        );
        assert!(!c.awaits(&req) && c.awaits(&wider));

        // Fourteen dates: twelve shown after two warm-up days.
        let fourteen = [-19, -18, -17, -14, -13, -12, -11, -10, -7, -6, -5, -4, -3, 0];
        assert!(c.on_loaded(&wider, Ok(collection(two_a_day(&fourteen))), at(30)));
        assert_eq!(
            (
                c.shown_days().len(),
                c.first_shown(),
                c.placeholder_days(),
                c.exhausted()
            ),
            (12, 4, 0, None)
        );

        // Fewer days load nothing and keep the loaded bars.
        let (bars, rev) = (c.bars.len(), c.rev());
        c.set_viewport(ChartViewport::reset(2.0), at(40));
        assert_eq!(
            (
                c.wants_more(),
                c.extend(at(99)),
                c.bars.len(),
                c.shown_days().len(),
                c.rev()
            ),
            (false, None, bars, 12, rev)
        );

        // Another symbol keeps the span, starts at the newest day's end and loads what it reaches.
        c.set_viewport(c.viewport().pan_days(3.0), at(50));
        let other = c.follow(Some("000001".into()), DAY, at(51)).unwrap();
        assert_eq!(
            (c.viewport(), other.days, other.warmup),
            (ChartViewport::reset(2.0), 4, 2)
        );
    }

    #[test]
    fn the_viewport_ends_twelve_bars_after_the_newest_bar() {
        let mut c = ChartState::default().with_view(1.0, 0);
        let req = c.follow(Some("600519".into()), DAY, at(0)).unwrap();
        // Without bars the anchor is the day's end.
        assert_eq!((c.axis().window(c.viewport()), c.needed_days()), ((0.0, 240.0), 1));
        // A forming 10:05 bar: the plot ends an hour of trading (12 bars) after it, at 11:05.
        assert!(c.on_loaded(
            &req,
            Ok(collection(vec![
                bar_on(-3, 330, 170_000, true),
                bar(30, 170_100, true),
                bar(35, 170_200, false)
            ])),
            at(1)
        ));
        let axis = c.axis();
        let newest = axis.bar_end(OPEN + 35 * MIN).unwrap();
        assert_eq!(axis.window(c.viewport()), (newest + 60.0 - 240.0, newest + 60.0));
        assert_eq!(c.needed_days(), 2, "a day back from 11:05 reaches into the day before");
        // After the close the room reaches beyond 15:00.
        c.on_data(&data(DAY, 330, 170_300, true), at(2));
        let axis = c.axis();
        let (_, day_end) = axis.day_extent(DAY).unwrap();
        assert_eq!(axis.window(c.viewport()).1, day_end + 60.0);
        assert_eq!(c.needed_days(), 1);
        // Another room, and none.
        let wide = c.clone().with_pad(24);
        assert_eq!(wide.axis().window(wide.viewport()).1, day_end + 120.0);
        let none = c.clone().with_pad(0);
        assert_eq!(none.axis().window(none.viewport()).1, day_end);
        assert_eq!(c.clone().with_pad(200).pad, MAX_PAD_BARS);
    }

    #[test]
    fn stick_right_waits_until_the_viewport_stayed_unmoved_and_unheld() {
        let mut c = ChartState::default().with_view(5.0, 0);
        assert_eq!(c.stick_right_in(at(0)), None, "at the newest day's end");
        c.set_viewport(c.viewport().pan_days(2.0), at(10));
        assert_eq!(c.stick_right_in(at(10)), Some(STICK_RIGHT_US));
        assert_eq!(c.stick_right_in(at(10) + 1_000_000), Some(STICK_RIGHT_US - 1_000_000));
        // Moving again starts the wait anew.
        c.set_viewport(c.viewport().pan_days(0.5), at(12));
        assert_eq!(c.stick_right_in(at(12)), Some(STICK_RIGHT_US));
        // Held by the pointer without moving: it waits for the pointer as well.
        c.hold_viewport(at(14));
        assert_eq!(c.stick_right_in(at(14) + 2_000_000), Some(STICK_RIGHT_US - 2_000_000));
        c.hold_viewport(at(13));
        assert_eq!(
            c.stick_right_in(at(14)),
            Some(STICK_RIGHT_US),
            "an earlier hold changes nothing"
        );
        assert_eq!(c.stick_right_in(at(14) + STICK_RIGHT_US), Some(0));
        assert_eq!(c.stick_right_in(at(99)), Some(0), "due stays due");
        // Back at the newest day's end, the span kept: nothing more to do.
        c.set_viewport(c.viewport().latest(), at(99));
        assert_eq!(
            (c.viewport(), c.stick_right_in(at(99))),
            (ChartViewport::reset(5.0), None)
        );
    }

    #[test]
    fn the_price_zoom_stays_with_the_symbol_and_goes_with_it() {
        let mut c = ChartState::default().with_view(5.0, 0);
        c.follow(Some("600519".into()), DAY, at(0));
        c.set_price_zoom(c.price_zoom().dragged(-100.0, true).panned(-10.0, 100.0), at(0));
        // Moving through time and new bars keep it, and it leaves the time viewport alone.
        c.set_viewport(c.viewport().pan_days(1.0), at(1));
        c.on_data(&data(DAY, 5, 170_000, false), at(2));
        assert_eq!(
            (c.price_zoom().factor(), c.price_zoom().shift(), c.viewport().span),
            (0.5, -0.05, 5.0)
        );
        // Another symbol starts fitted and not moved, its span kept.
        c.follow(Some("000001".into()), DAY, at(3));
        assert_eq!((c.price_zoom(), c.viewport().span), (PriceZoom::default(), 5.0));
    }

    #[test]
    fn stick_right_moves_the_prices_back_only_after_a_move_back_in_time() {
        let mut c = ChartState::default().with_view(5.0, 0);
        let zoomed = PriceZoom::default().dragged(100.0, true);
        let shifted = zoomed.panned(40.0, 200.0);
        // Prices moved up or down at the newest day's end are not away: they stay.
        c.set_price_zoom(shifted, at(1));
        assert_eq!(c.stick_right_in(at(1) + STICK_RIGHT_US), None);
        // Moved back in time a little as well, the wait counts from the last move of either, and
        // holding the plot keeps it waiting.
        c.set_viewport(c.viewport().pan_days(0.25), at(10));
        c.set_price_zoom(shifted.panned(10.0, 200.0), at(12));
        assert_eq!(c.stick_right_in(at(12) + 1_000_000), Some(STICK_RIGHT_US - 1_000_000));
        c.set_price_zoom(c.price_zoom(), at(14));
        assert_eq!(
            c.stick_right_in(at(14)),
            Some(STICK_RIGHT_US - 2_000_000),
            "no change is no move"
        );
        c.hold_viewport(at(14));
        assert_eq!(c.stick_right_in(at(14) + STICK_RIGHT_US), Some(0));
        // No more than 5 % of the span back: only the viewport goes back, the prices stay.
        let kept = c.price_zoom();
        c.back_to_latest(at(99));
        assert_eq!(
            (c.viewport(), c.price_zoom(), c.stick_right_in(at(99))),
            (ChartViewport::reset(5.0), kept, None)
        );
        // Further back: the prices go back to the middle as well, their zoom kept.
        c.set_viewport(c.viewport().pan_days(0.3), at(100));
        c.back_to_latest(at(199));
        assert_eq!((c.viewport(), c.price_zoom()), (ChartViewport::reset(5.0), zoomed));
    }

    #[test]
    fn a_store_without_earlier_bars_loads_no_larger_window() {
        let mut c = ChartState::default().with_view(5.0, 2);
        let req = c.follow(Some("600519".into()), DAY, at(0)).unwrap();
        // Four dates where nine were asked for: no earlier bars, every date shown, one day of the
        // viewport a placeholder in front of them.
        assert!(c.on_loaded(&req, Ok(collection(two_a_day(&[-5, -4, -3, 0]))), at(1)));
        assert_eq!(
            (
                c.exhausted(),
                c.shown_days().len(),
                c.first_shown(),
                c.placeholder_days()
            ),
            (Some(4), 4, 0, 1)
        );
        assert_eq!(c.axis().placeholder(), Some((0.0, 240.0)));
        c.set_viewport(c.viewport().set_span(30.0), at(2));
        assert_eq!(
            (c.needed_days(), c.placeholder_days(), c.wants_more(), c.extend(at(99))),
            (30, 26, false, None)
        );
        // Panning stops with the oldest of the four days still on the plot (the anchor lies a
        // quarter of a day after the newest 15:00 bar); a span below one day keeps that much of it.
        c.set_viewport(c.viewport().pan_days(100.0), at(2));
        assert_eq!(
            c.viewport(),
            ChartViewport {
                span: 30.0,
                offset: 3.25
            }
        );
        c.set_viewport(
            ChartViewport {
                span: 0.5,
                offset: 100.0,
            },
            at(2),
        );
        assert_eq!(
            c.viewport(),
            ChartViewport {
                span: 0.5,
                offset: 3.75
            }
        );
        c.set_viewport(ChartViewport::reset(30.0), at(2));

        // Eight dates for seven days after two warm-up days: one warm-up day.
        let again = c.reload(at(3)).unwrap();
        assert_eq!(again, req, "the window stays");
        assert!(c.on_loaded(
            &again,
            Ok(collection(two_a_day(&[-11, -10, -7, -6, -5, -4, -3, 0]))),
            at(4)
        ));
        assert_eq!((c.exhausted(), c.shown_days().len(), c.first_shown()), (Some(8), 7, 2));

        // A load cut off at its page limit says nothing about earlier bars.
        let again = c.reload(at(5)).unwrap();
        let cut = BarsCollection {
            end: BarsEnd::PageLimit,
            ..collection(two_a_day(&[-3, 0]))
        };
        assert!(c.on_loaded(&again, Ok(cut), at(6)));
        assert_eq!(
            (c.exhausted(), c.wants_more(), c.extend_in(at(6))),
            (None, true, Some(0))
        );

        // A move to the next trading day forgets it as well, and its load covers the viewport.
        let again = c.reload(at(7)).unwrap();
        assert!(c.on_loaded(&again, Ok(collection(two_a_day(&[-3, 0]))), at(7)));
        assert_eq!(c.exhausted(), Some(2));
        // Its empty day after the newest 15:00 bar adds three quarters of a day to what the
        // viewport reaches.
        let next = c
            .on_data(&value(20_261_103, bar_on(1, 5, 170_400, false)), at(8))
            .unwrap();
        assert_eq!(
            (c.exhausted(), next.day, next.days),
            (None, 20_261_103, window_days(31))
        );
        assert!(c.on_loaded(&next, Ok(collection(two_a_day(&[-3, 0, 1]))), at(9)));
        assert_eq!(c.exhausted(), Some(3));
        // And so does another symbol.
        c.follow(Some("000001".into()), DAY, at(10));
        assert_eq!(c.exhausted(), None);
    }

    #[test]
    fn a_new_trading_day_keeps_a_panned_view_on_its_dates() {
        // Two days viewed, four loaded after two warm-up days.
        let mut c = ChartState::default().with_view(2.0, 2);
        let req = c.follow(Some("600519".into()), DAY, at(0)).unwrap();
        assert_eq!(req.days, 4);
        assert!(c.on_loaded(&req, Ok(collection(two_a_day(&[-7, -6, -5, -4, -3, 0]))), at(1)));
        assert_eq!(c.visible_days(), vec![20_261_030, DAY]);
        // At its anchor the view follows onto the next day: two days back from 12 bars after
        // 09:35 reach into the day before the last.
        let next = c
            .on_data(&value(20_261_103, bar_on(1, 5, 170_400, false)), at(2))
            .unwrap();
        assert_eq!(
            (c.viewport().offset, c.visible_days()),
            (0.0, vec![20_261_030, DAY, 20_261_103])
        );
        assert!(c.on_loaded(&next, Ok(collection(two_a_day(&[-6, -5, -4, -3, 0, 1]))), at(3)));
        assert_eq!(c.shown_days(), &[20_261_029, 20_261_030, DAY, 20_261_103]);

        // A day and a half back, the newest bar moving from 15:00 to the next day's 09:35 moves
        // the offset by as much (five minutes): the same times stay in view, and the load of that
        // day covers the five days the view reaches after the move.
        c.set_viewport(c.viewport().pan_days(1.5), at(4));
        assert_eq!(c.visible_days(), vec![20_261_029, 20_261_030, DAY]);
        // The plot's edges measured from the start of DAY, which more days in front of it move.
        let window = |c: &ChartState| {
            let axis = c.axis();
            let start = axis.day_extent(DAY).unwrap().0;
            let (from, to) = axis.window(c.viewport());
            (from - start, to - start)
        };
        let before = window(&c);
        let later = c
            .on_data(&value(20_261_104, bar_on(2, 5, 170_500, false)), at(5))
            .unwrap();
        let v = c.viewport();
        assert!((v.offset - (1.5 + 5.0 / 240.0)).abs() < 1e-9 && v.span == 2.0, "{v:?}");
        let after = window(&c);
        assert!(
            (after.0 - before.0).abs() < 1e-9 && (after.1 - before.1).abs() < 1e-9,
            "{before:?} {after:?}"
        );
        assert_eq!(c.visible_days(), vec![20_261_029, 20_261_030, DAY]);
        assert_eq!(
            later,
            LoadRequest {
                symbol: "600519".into(),
                day: 20_261_104,
                days: 7,
                warmup: 2
            }
        );
        // Another symbol starts at the newest day's end again.
        c.follow(Some("000001".into()), 20_261_104, at(6));
        assert_eq!(c.viewport(), ChartViewport::reset(2.0));
    }

    #[test]
    fn the_viewport_pans_zooms_and_steps_inside_its_limits() {
        let v = ChartViewport::reset(5.0);
        assert_eq!((v.span, v.offset, v.needed_days(), v.days()), (5.0, 0.0, 5, 5));
        // Back in time and forward again, never past the newest day's end nor 250 days back.
        let back = v.pan_days(2.5);
        assert_eq!((back.offset, back.needed_days()), (2.5, 8));
        assert_eq!((back.pan_days(-1.0).offset, back.pan_days(-10.0).offset), (1.5, 0.0));
        assert_eq!(
            (v.pan_days(1_000.0).offset, v.pan_days(1_000.0).needed_days()),
            (245.0, MAX_CHART_DAYS)
        );
        assert_eq!(v.pan_days(f64::NAN), v);
        assert_eq!(
            ChartViewport {
                span: 5.0,
                offset: 1e-12
            }
            .clamp()
            .offset,
            0.0,
            "a rounding error is the newest end"
        );
        // Zooming keeps the time under the pointer where it is.
        let under = |v: ChartViewport, anchor: f64| v.offset + v.span * (1.0 - anchor);
        let zoomed = back.zoom(0.5, 0.25);
        assert_eq!((zoomed.span, zoomed.offset), (2.5, 4.375));
        assert_eq!(under(zoomed, 0.25), under(back, 0.25));
        let wide = back.zoom(1.6, 0.75);
        assert!((under(wide, 0.75) - under(back, 0.75)).abs() < 1e-12 && wide.span == 8.0);
        // ... unless a limit stops it: the newest day's end, the fewest and the most days.
        assert_eq!(
            v.zoom(2.0, 0.5),
            ChartViewport {
                span: 10.0,
                offset: 0.0
            }
        );
        assert_eq!(
            (v.zoom(1e-6, 0.5).span, v.zoom(1e6, 0.5)),
            (
                MIN_SPAN,
                ChartViewport {
                    span: 250.0,
                    offset: 0.0
                }
            )
        );
        assert_eq!((v.zoom(0.0, 0.5), v.zoom(f64::NAN, 0.5), v.zoom(-2.0, 0.5)), (v, v, v));
        assert_eq!(
            v.zoom(0.5, 1.0),
            ChartViewport { span: 2.5, offset: 0.0 },
            "at the right edge the right edge stays"
        );
        // "Stick right" zooms around the right edge wherever the pointer is: the newest bar stays.
        assert_eq!(
            (v.zoom_at(0.5, Some(0.2), true), v.zoom_at(2.0, Some(0.2), true)),
            (v.zoom(0.5, 1.0), v.zoom(2.0, 1.0))
        );
        assert_eq!(
            (
                back.zoom_at(0.5, Some(0.25), true).offset,
                back.zoom_at(0.5, Some(0.25), false)
            ),
            (2.5, zoomed)
        );
        assert_eq!(
            back.zoom_at(0.5, None, false),
            back.zoom(0.5, 1.0),
            "without a pointer the right edge stays"
        );
        // A span keeps the right edge, and the view 250 days back at most.
        assert_eq!(back.set_span(3.0), ChartViewport { span: 3.0, offset: 2.5 });
        assert_eq!(
            back.set_span(249.0),
            ChartViewport {
                span: 249.0,
                offset: 1.0
            }
        );
        assert_eq!(
            (
                ChartViewport::reset(0.0).span,
                ChartViewport::reset(300.0).span,
                ChartViewport::reset(f64::NAN).span
            ),
            (MIN_SPAN, 250.0, 5.0)
        );
        assert_eq!(back.latest(), v);
        // Steps of whole days, never the other way.
        let step = |span: f64, d: i64| ChartViewport::reset(span).step(d).span;
        assert_eq!(
            (
                step(5.0, 1),
                step(5.0, -1),
                step(1.0, -1),
                step(250.0, 1),
                step(3.0, -10)
            ),
            (6.0, 4.0, 1.0, 250.0, 1.0)
        );
        assert_eq!(
            (step(4.6, 1), step(4.6, -1), step(0.25, 1), step(0.25, -1)),
            (6.0, 4.0, 1.0, 0.25)
        );
        assert_eq!(
            back.step(1),
            ChartViewport { span: 6.0, offset: 2.5 },
            "the right edge stays"
        );
        // The days reached and the header's number.
        assert_eq!(
            (
                ChartViewport::reset(0.25).needed_days(),
                ChartViewport::reset(0.25).days()
            ),
            (1, 1)
        );
        assert_eq!(
            (
                ChartViewport::reset(4.4).days(),
                ChartViewport { span: 2.0, offset: 3.0 }.needed_days()
            ),
            (4, 5)
        );
        // Windows: a fifth more, at least two days, at most 250.
        let windows = [0, 1, 5, 10, 11, 100, 208, 209, 250].map(window_days);
        assert_eq!(windows, [3, 3, 7, 12, 14, 120, 250, 250, 250]);
    }

    #[test]
    fn placeholder_days_lead_the_axis_and_the_view_slices_it() {
        let axis = DaysAxis::new(vec![20_261_029, 20_261_030, DAY]).with_lead(2);
        assert_eq!(
            (axis.span(), axis.placeholder(), axis.boundaries()),
            (1200.0, Some((0.0, 480.0)), vec![480.0, 720.0, 960.0])
        );
        assert_eq!(
            (axis.day_extent(20_261_029), axis.bar_center(OPEN + 5 * MIN)),
            (Some((480.0, 720.0)), Some(962.5))
        );
        assert_eq!(DaysAxis::new(vec![DAY]).placeholder(), None);
        // Two days at the newest end, then a day and a half back from there.
        assert_eq!(axis.window(ChartViewport::reset(2.0)), (720.0, 1200.0));
        assert_eq!(axis.visible_days(720.0, 1200.0), &[20_261_030, DAY]);
        assert_eq!(axis.window(ChartViewport { span: 2.0, offset: 1.5 }), (360.0, 840.0));
        assert_eq!(axis.visible_days(360.0, 840.0), &[20_261_029, 20_261_030]);
        assert_eq!(axis.visible_days(0.0, 480.0), &[] as &[u32], "placeholder days only");
        assert_eq!(
            axis.visible_days(0.0, 480.0 + 1e-9),
            &[] as &[u32],
            "a rounding error reaches no day"
        );
        assert_eq!(axis.visible_days(1199.0, 1200.0), &[DAY]);
        // Placeholder days have no label.
        let labels = axis.labels(1.0);
        assert_eq!(
            labels.iter().map(|l| (l.pos, l.text.as_str())).collect::<Vec<_>>(),
            vec![(480.0, "10/29"), (720.0, "10/30"), (960.0, "11/2")]
        );
        // A single day after placeholder days is labelled with its date too.
        assert_eq!(DaysAxis::new(vec![DAY]).with_lead(1).labels(1.0)[0].text, "11/2");
    }

    #[test]
    fn date_labels_thin_out_from_the_newest_day_and_lines_follow_them() {
        let steps = [240.0, 90.0, 89.9, 30.0, 10.0, 0.0, f64::NAN].map(label_step);
        assert_eq!(steps, [1, 1, 2, 3, 9, usize::MAX, usize::MAX]);
        // Ten days up to Monday 11-02 after three placeholder days.
        let days: Vec<u32> = (0..10).map(|k| weekdays_back(DAY, 9 - k).unwrap()).collect();
        let axis = DaysAxis::new(days.clone()).with_lead(3);
        // 40 px a day: every third day counted back from the newest, 120 px apart.
        let px = 40.0 / 240.0;
        let labels = axis.labels(px);
        let labelled: Vec<String> = [0, 3, 6, 9].iter().map(|k| month_day(days[*k])).collect();
        assert_eq!(labels.iter().map(|l| l.text.clone()).collect::<Vec<_>>(), labelled);
        assert!(labels.windows(2).all(|w| (w[1].pos - w[0].pos) * px >= MIN_LABEL_PX));
        assert_eq!(
            labels.last().map(|l| (l.pos, l.text.as_str())),
            Some((12.0 * 240.0, "11/2")),
            "the newest day is always labelled"
        );
        assert!(labels.iter().all(|l| l.pos >= 3.0 * 240.0 && l.weekday.is_some()));
        // Lines at every day's start (the end of the placeholder days included) while a day is
        // 6 px wide, at the labelled days only below that.
        assert_eq!(axis.boundaries(), (3..13).map(|k| k as f64 * 240.0).collect::<Vec<_>>());
        assert_eq!(axis.separators(px), axis.boundaries());
        assert_eq!(axis.separators(6.0 / 240.0), axis.boundaries());
        let narrow = 5.0 / 240.0;
        assert_eq!(
            (axis.labels(narrow).len(), axis.separators(narrow)),
            (1, vec![12.0 * 240.0])
        );
        assert_eq!(axis.separators(5.9 / 240.0).len(), 1);
        // A day of 480 px labels every day and the times inside.
        let wide = axis.labels(2.0);
        assert_eq!(wide.iter().filter(|l| l.weekday.is_some()).count(), 10);
        assert_eq!(wide.len(), 10 * 4 + 1);
    }

    #[test]
    fn only_the_bars_reaching_into_the_view_are_drawn() {
        // Bars 4 to 13 centred every 5 minutes from 2.5, each 2.5 minutes to either side.
        let centers: Vec<(usize, f64)> = (0..10).map(|i| (i + 4, 2.5 + 5.0 * i as f64)).collect();
        let range = |from: f64, to: f64| {
            visible_bars(&centers, from, to, 2.5)
                .iter()
                .map(|(i, _)| *i)
                .collect::<Vec<_>>()
        };
        assert_eq!(range(0.0, 50.0), (4..14).collect::<Vec<_>>());
        assert_eq!(range(11.0, 19.0), vec![6, 7]);
        assert_eq!(range(10.0, 20.0), vec![5, 6, 7, 8], "bars touching the edges");
        assert_eq!(range(-100.0, 0.0), vec![4]);
        assert!(range(60.0, 70.0).is_empty() && range(-10.0, -1.0).is_empty() && range(30.0, 20.0).is_empty());
        assert!(visible_bars(&[], 0.0, 1.0, 2.5).is_empty());
    }

    /// A bar of [`bar`] with `volume` shares.
    fn traded(end_min: i64, close: i64, volume: u64, is_final: bool) -> BarItem {
        BarItem {
            volume,
            ..bar(end_min, close, is_final)
        }
    }

    #[test]
    fn indicators_are_kept_until_the_bars_or_the_settings_change() {
        let vp = VpParams {
            left: 1,
            right: 1,
            rows: 4,
            va_pct: 0.68,
        };
        let tone = ToneParams {
            ma_len: 2,
            heavy: 1.5,
            light: 0.5,
        };
        let mut c = ChartState::default();
        assert_eq!(c.indicators(&vp, &tone), None, "no bars");
        let req = c.follow(Some("600519".into()), DAY, at(0)).unwrap();
        // Highs 1705, 1710, 1700, 1703 and lows 1700, 1700, 1695, 1700; the 09:50 bar forms.
        let loaded = vec![
            traded(5, 170_500, 100, true),
            traded(10, 171_000, 400, true),
            traded(15, 169_500, 100, true),
            traded(20, 170_300, 100, false),
        ];
        assert!(c.on_loaded(&req, Ok(collection(loaded)), at(1)));
        let ind = c.indicators(&vp, &tone).unwrap();
        assert_eq!(ind.scale, 2);
        // 09:40 is a swing high; 09:45 would need the forming bar to be a swing low.
        assert_eq!(
            ind.profiles
                .pivots
                .iter()
                .map(|p| (p.index, p.high, p.low))
                .collect::<Vec<_>>(),
            vec![(1, true, false)]
        );
        assert!(ind.profiles.segments.is_empty());
        assert_eq!(ind.profiles.developing.as_ref().map(|s| (s.x1, s.x2)), Some((1, 3)));
        // Averages of two bars: none, 250, 250, 100; the forming bar has no tone.
        assert_eq!(
            ind.tones,
            vec![Some(Tone::Normal), Some(Tone::Heavy), Some(Tone::Light), None]
        );

        // The same bars and settings: the same computation, its tones the same allocation.
        let first = ind.tones.as_ptr();
        assert_eq!(c.indicators(&vp, &tone).unwrap().tones.as_ptr(), first);
        assert_eq!(c.computed_indicators(&vp, &tone).unwrap().tones.as_ptr(), first);
        assert_eq!(
            c.computed_indicators(&VpParams { rows: 5, ..vp }, &tone),
            None,
            "computed for other settings"
        );

        // The forming bar completes: computed again, with the swing low and one segment.
        c.on_data(&value(DAY, traded(20, 170_300, 100, true)), at(2));
        assert_eq!(c.computed_indicators(&vp, &tone), None, "the bars changed");
        let ind = c.indicators(&vp, &tone).unwrap();
        assert_eq!(
            ind.profiles.pivots.iter().map(|p| p.index).collect::<Vec<_>>(),
            vec![1, 2]
        );
        assert_eq!(
            ind.profiles
                .segments
                .iter()
                .map(|s| (s.x1, s.x2, s.confirm))
                .collect::<Vec<_>>(),
            vec![(1, 2, Some(3))]
        );
        assert_eq!(ind.profiles.developing.as_ref().map(|s| (s.x1, s.x2)), Some((2, 3)));
        assert_eq!(
            ind.tones,
            vec![
                Some(Tone::Normal),
                Some(Tone::Heavy),
                Some(Tone::Light),
                Some(Tone::Normal)
            ]
        );

        // Other settings are computed again too: two bars on each side find no swing point,
        // and an average of one bar is the bar itself.
        let wide = VpParams {
            left: 2,
            right: 2,
            ..vp
        };
        assert!(c.indicators(&wide, &tone).unwrap().profiles.pivots.is_empty());
        let ind = c.indicators(&vp, &ToneParams { ma_len: 1, ..tone }).unwrap();
        assert_eq!(ind.tones, vec![Some(Tone::Normal); 4]);
        assert_eq!(ind.profiles.pivots.len(), 2);

        // A non-final bar in the middle has no tone either.
        let mut c = ChartState::default();
        let req = c.follow(Some("600519".into()), DAY, at(0)).unwrap();
        assert!(c.on_loaded(
            &req,
            Ok(collection(vec![
                traded(5, 170_500, 100, true),
                traded(10, 171_000, 400, false),
                traded(15, 169_500, 100, true)
            ])),
            at(1)
        ));
        assert_eq!(
            c.indicators(&vp, &tone).unwrap().tones,
            vec![Some(Tone::Normal), None, Some(Tone::Light)]
        );
        let follow = c.rev();
        c.follow(Some("000001".into()), DAY, at(2));
        assert!(c.rev() > follow);
        assert_eq!(c.indicators(&vp, &tone), None, "another symbol has no bars yet");
    }
}

#[cfg(test)]
mod placement_tests {
    use kunlun_client::{market_local_to_utc, Market};

    use super::*;

    /// Shown days: a Friday, the Monday after the weekend and the Tuesday after it.
    const FRIDAY: u32 = 20_261_204;
    const MONDAY: u32 = 20_261_207;
    const TUESDAY: u32 = 20_261_208;

    /// Axis minutes of the start of each shown day.
    const FRIDAY_AT: f64 = 0.0;
    const MONDAY_AT: f64 = 240.0;
    const TUESDAY_AT: f64 = 480.0;
    /// The end of the axis.
    const END: f64 = 720.0;

    fn axis() -> DaysAxis {
        DaysAxis::new(vec![FRIDAY, MONDAY, TUESDAY])
    }

    /// UTC microseconds of `h:m:s` Shanghai time on `YYYYMMDD`.
    fn at(day: u32, h: u32, m: u32, s: u32) -> i64 {
        let local = day_date(day).unwrap().and_hms_opt(h, m, s).unwrap();
        market_local_to_utc(Market::CnA, local).unwrap()
    }

    fn snapped(pos: f64, why: SnapReason) -> Placement {
        Placement::Snapped { pos, why }
    }

    #[test]
    fn a_time_in_a_slot_is_at_the_slots_centre() {
        let axis = axis();
        // The slot ending 10:35 starts 60 minutes after the open and is 5 long.
        assert_eq!(
            axis.position_at(at(TUESDAY, 10, 35, 0)),
            Placement::At(TUESDAY_AT + 62.5)
        );
        // Any time in (10:30, 10:35] is in that slot, the end included.
        assert_eq!(
            axis.position_at(at(TUESDAY, 10, 30, 1)),
            Placement::At(TUESDAY_AT + 62.5)
        );
        assert_eq!(
            axis.position_at(at(TUESDAY, 10, 34, 59)),
            Placement::At(TUESDAY_AT + 62.5)
        );
        assert_eq!(
            axis.position_at(at(TUESDAY, 10, 35, 1)),
            Placement::At(TUESDAY_AT + 67.5)
        );
        // The first and the last slot of each session.
        assert_eq!(axis.position_at(at(MONDAY, 9, 35, 0)), Placement::At(MONDAY_AT + 2.5));
        assert_eq!(
            axis.position_at(at(MONDAY, 11, 30, 0)),
            Placement::At(MONDAY_AT + 117.5)
        );
        assert_eq!(axis.position_at(at(MONDAY, 13, 5, 0)), Placement::At(MONDAY_AT + 122.5));
        assert_eq!(axis.position_at(at(MONDAY, 15, 0, 0)), Placement::At(MONDAY_AT + 237.5));
        // The first shown day is on the axis like the others.
        assert_eq!(axis.position_at(at(FRIDAY, 9, 35, 0)), Placement::At(FRIDAY_AT + 2.5));
    }

    #[test]
    fn the_midday_break_is_where_the_sessions_join() {
        let axis = axis();
        let join = TUESDAY_AT + 120.0;
        for (h, m, s) in [(11, 30, 1), (12, 5, 0), (13, 0, 0)] {
            assert_eq!(
                axis.position_at(at(TUESDAY, h, m, s)),
                snapped(join, SnapReason::LunchBreak),
                "{h}:{m}:{s}"
            );
        }
        assert_eq!(axis.position_at(at(TUESDAY, 13, 0, 1)), Placement::At(join + 2.5));
    }

    #[test]
    fn before_the_open_is_the_first_slot_and_after_the_close_the_last() {
        let axis = axis();
        for (h, m) in [(0, 0), (9, 15), (9, 20), (9, 30)] {
            assert_eq!(
                axis.position_at(at(MONDAY, h, m, 0)),
                snapped(MONDAY_AT + 2.5, SnapReason::BeforeOpen),
                "{h}:{m}"
            );
        }
        assert_eq!(axis.position_at(at(MONDAY, 9, 30, 1)), Placement::At(MONDAY_AT + 2.5));
        for (h, m, s) in [(15, 0, 1), (15, 30, 0), (23, 59, 59)] {
            assert_eq!(
                axis.position_at(at(MONDAY, h, m, s)),
                snapped(MONDAY_AT + 237.5, SnapReason::AfterClose),
                "{h}:{m}:{s}"
            );
        }
        // The first shown day before its open is on the axis too.
        assert_eq!(
            axis.position_at(at(FRIDAY, 9, 0, 0)),
            snapped(FRIDAY_AT + 2.5, SnapReason::BeforeOpen)
        );
    }

    #[test]
    fn a_day_between_shown_days_is_the_seam_between_them() {
        let axis = axis();
        // Saturday and Sunday between Friday and Monday.
        for day in [20_261_205, 20_261_206] {
            assert_eq!(
                axis.position_at(at(day, 10, 0, 0)),
                snapped(MONDAY_AT, SnapReason::NotATradingDay)
            );
        }
        // A weekday that has no bars (a holiday, a day not loaded) between two shown days too.
        let gap = DaysAxis::new(vec![FRIDAY, TUESDAY]);
        assert_eq!(
            gap.position_at(at(MONDAY, 10, 0, 0)),
            snapped(240.0, SnapReason::NotATradingDay)
        );
        // Placeholder days in front move every position by their length.
        let led = DaysAxis::new(vec![FRIDAY, TUESDAY]).with_lead(2);
        assert_eq!(led.position_at(at(FRIDAY, 9, 35, 0)), Placement::At(480.0 + 2.5));
        assert_eq!(
            led.position_at(at(MONDAY, 10, 0, 0)),
            snapped(720.0, SnapReason::NotATradingDay)
        );
    }

    #[test]
    fn a_time_before_the_first_day_has_no_place() {
        let axis = axis();
        assert_eq!(axis.position_at(at(20_261_203, 10, 0, 0)), Placement::Before);
        assert_eq!(axis.position_at(at(20_251_203, 10, 0, 0)), Placement::Before);
        assert_eq!(axis.position_at(i64::MIN), Placement::Before);
        assert_eq!(Placement::Before.pos(), None);
        // No day at all: nothing has a place, and no position has a time.
        let empty = DaysAxis::new(Vec::new());
        assert_eq!(empty.position_at(at(MONDAY, 10, 0, 0)), Placement::Before);
        assert_eq!(empty.time_at(10.0), None);
    }

    #[test]
    fn times_after_the_newest_day_count_the_weekdays_that_follow() {
        let axis = axis();
        // Wednesday 12-09 follows the newest shown day at once.
        assert_eq!(
            axis.position_at(at(20_261_209, 10, 35, 0)),
            snapped(END + 62.5, SnapReason::Future)
        );
        assert_eq!(
            axis.position_at(at(20_261_210, 9, 35, 0)),
            snapped(END + 240.0 + 2.5, SnapReason::Future)
        );
        // The time of a day still gets its break and its open snapped.
        assert_eq!(
            axis.position_at(at(20_261_209, 12, 0, 0)),
            snapped(END + 120.0, SnapReason::Future)
        );
        // The weekend takes no room: Monday 12-14 is the fourth weekday after Tuesday.
        assert_eq!(
            axis.position_at(at(20_261_214, 9, 35, 0)),
            snapped(END + 3.0 * 240.0 + 2.5, SnapReason::Future)
        );
        assert_eq!(
            axis.position_at(at(20_261_212, 9, 35, 0)),
            snapped(END + 3.0 * 240.0, SnapReason::Future),
            "a Saturday is the seam before Monday"
        );
        assert_eq!(
            axis.position_at(at(20_261_213, 9, 35, 0)),
            axis.position_at(at(20_261_212, 9, 35, 0))
        );
        // A year ahead is far, but has a place.
        let far = axis.position_at(at(20_271_208, 10, 0, 0));
        assert!(far.pos().unwrap() > END + 200.0 * 240.0, "{far:?}");
    }

    #[test]
    fn a_slot_position_is_one_time_and_back() {
        let axis = axis();
        let days = [FRIDAY, MONDAY, TUESDAY];
        for day in days {
            for end in TradingAxis::cna().bar_ends(day) {
                let Placement::At(pos) = axis.position_at(end) else {
                    panic!("{end} is a slot")
                };
                assert_eq!(axis.time_at(pos), Some(end));
            }
        }
        // The same over days after the shown ones, where the weekend is skipped.
        for day in [20_261_209, 20_261_211, 20_261_214, 20_261_215] {
            for end in TradingAxis::cna().bar_ends(day) {
                let pos = axis.position_at(end).pos().unwrap();
                assert_eq!(axis.time_at(pos), Some(end), "{day} {end}");
            }
        }
        // With placeholder days in front.
        let led = DaysAxis::new(vec![MONDAY, TUESDAY]).with_lead(3);
        let end = at(TUESDAY, 14, 0, 0);
        assert_eq!(led.time_at(led.position_at(end).pos().unwrap()), Some(end));
    }

    #[test]
    fn a_position_is_the_slot_it_lies_in() {
        let axis = axis();
        // 10:35 of Tuesday, from the slot's start to just before its end.
        for pos in [TUESDAY_AT + 60.0, TUESDAY_AT + 62.5, TUESDAY_AT + 64.99] {
            assert_eq!(axis.time_at(pos), Some(at(TUESDAY, 10, 35, 0)), "{pos}");
        }
        // The join of the sessions is the first slot of the afternoon, the end of the axis the first
        // slot of the next weekday.
        assert_eq!(axis.time_at(TUESDAY_AT + 120.0), Some(at(TUESDAY, 13, 5, 0)));
        assert_eq!(axis.time_at(END), Some(at(20_261_209, 9, 35, 0)));
        assert_eq!(axis.time_at(END + 3.0 * 240.0 + 100.0), Some(at(20_261_214, 11, 15, 0)));
        assert_eq!(axis.time_at(FRIDAY_AT), Some(at(FRIDAY, 9, 35, 0)));
        // No time before the axis, none for a position that is not a number or absurdly far.
        assert_eq!(axis.time_at(-0.5), None);
        assert_eq!(axis.time_at(f64::NAN), None);
        assert_eq!(axis.time_at(f64::INFINITY), None);
        assert_eq!(axis.time_at(1e12), None);
        let led = DaysAxis::new(vec![MONDAY, TUESDAY]).with_lead(2);
        assert_eq!(led.time_at(479.0), None, "in the placeholder days");
        assert_eq!(led.time_at(480.0), Some(at(MONDAY, 9, 35, 0)));
    }

    #[test]
    fn slots_are_counted_over_breaks_nights_and_weekends() {
        // 11:20 is the slot ending 11:20; 11:25, 11:30, then the afternoon's first slot.
        assert_eq!(shift_slots(at(TUESDAY, 11, 20, 0), 3), at(TUESDAY, 13, 5, 0));
        assert_eq!(shift_slots(at(FRIDAY, 14, 55, 0), 2), at(MONDAY, 9, 35, 0));
        assert_eq!(shift_slots(at(MONDAY, 9, 35, 0), -1), at(FRIDAY, 15, 0, 0));
        assert_eq!(shift_slots(at(TUESDAY, 13, 5, 0), -1), at(TUESDAY, 11, 30, 0));
        // Zero keeps a slot's end.
        assert_eq!(shift_slots(at(TUESDAY, 10, 35, 0), 0), at(TUESDAY, 10, 35, 0));
        // A whole week of slots is a week.
        assert_eq!(shift_slots(at(TUESDAY, 10, 35, 0), 5 * 48), at(20_261_215, 10, 35, 0));
        assert_eq!(shift_slots(at(TUESDAY, 10, 35, 0), -5 * 48), at(20_261_201, 10, 35, 0));
        // A time inside a slot is counted in it.
        assert_eq!(shift_slots(at(TUESDAY, 10, 32, 10), 1), at(TUESDAY, 10, 40, 0));
    }

    #[test]
    fn a_time_outside_the_slots_is_counted_where_the_axis_places_it() {
        // A break counts as the slot ending 11:30, the open as the first slot, the close as the last.
        assert_eq!(shift_slots(at(TUESDAY, 12, 0, 0), 1), at(TUESDAY, 13, 5, 0));
        assert_eq!(shift_slots(at(TUESDAY, 9, 0, 0), 1), at(TUESDAY, 9, 40, 0));
        assert_eq!(shift_slots(at(TUESDAY, 15, 30, 0), 1), at(20_261_209, 9, 35, 0));
        // A weekend is the Friday's close.
        assert_eq!(shift_slots(at(20_261_205, 10, 0, 0), 1), at(MONDAY, 9, 35, 0));
        assert_eq!(shift_slots(at(20_261_206, 10, 0, 0), -1), at(FRIDAY, 14, 55, 0));
        // A time that cannot be converted, and a result outside the calendar, stay.
        assert_eq!(shift_slots(i64::MAX, 1), i64::MAX);
        assert_eq!(shift_slots(at(TUESDAY, 10, 35, 0), i64::MAX), at(TUESDAY, 10, 35, 0));
        assert_eq!(shift_slots(at(TUESDAY, 10, 35, 0), i64::MIN), at(TUESDAY, 10, 35, 0));
    }

    #[test]
    fn weekdays_are_numbered_without_weekends() {
        let date = |day| day_date(day).unwrap();
        let (friday, monday) = (weekday_ordinal(date(FRIDAY)), weekday_ordinal(date(MONDAY)));
        assert_eq!(monday, friday + 1);
        for day in [20_261_205, 20_261_206] {
            assert_eq!(weekday_ordinal(date(day)), friday, "a weekend day counts as the Friday");
        }
        for day in [FRIDAY, MONDAY, TUESDAY, 20_000_103, 20_291_231] {
            assert_eq!(weekday_of_ordinal(weekday_ordinal(date(day))), Some(date(day)), "{day}");
        }
        assert_eq!(weekday_ordinal(date(10_101)), 0, "0001-01-01 is the first Monday");
        assert_eq!(weekday_of_ordinal(i64::MAX), None);
    }
}
