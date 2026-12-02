//! Volume profile anchored on swing points.
//!
//! A swing high (low) is a bar whose high (low) is strictly above (below) the high (low) of
//! every other bar within `left` bars before it and `right` bars after it; it becomes known
//! `right` bars later, and only bars that may confirm (all of them, or all but the newest while
//! it is still forming) take part in that. A bar that is both counts once, with both flags.
//! Two consecutive swing points bound a segment (both ends included, so two neighbouring
//! segments share the swing point's bar), and the bars from the last swing point to the newest
//! bar form the developing segment; before the first swing point there is none, and without
//! swing points there are no segments at all.
//!
//! A segment's price range is cut into rows: `rows` equal rows, or one row per tick centred on
//! the tick when the range has no more ticks than rows. Each row includes its lower edge and
//! excludes its upper one, except the top row, which includes the segment's highest price. Each
//! bar adds its volume, split equally by price step over its range, to every row it touches; a
//! bar of one price adds its whole volume to the one row it touches. The row with the most
//! volume (the lowest of equal ones) is the point of control, and the value area grows from it
//! one row at a time towards the heavier neighbour (upwards on a tie) until it holds the
//! configured share of the row volume, reaches both ends, or both neighbours are empty. A
//! segment of one bar, one price or no volume has no rows: [`Segment::rows`] is `None` and the
//! segment's bars are still known.
//!
//! Prices are integer ticks of one scale ([`vp_bars`]), so swing comparisons are exact; rows and
//! levels are `f64` in ticks, every row edge computed from the segment's low on its own rather
//! than by adding steps. Nothing here depends on egui.

use std::ops::RangeInclusive;

use kunlun_client::BarItem;

/// Bars on a side of a swing point the settings and the chart's parameters accept.
pub const PIVOT_BARS: RangeInclusive<usize> = 2..=50;

/// Price rows of a segment the settings and the chart's parameters accept.
pub const PROFILE_ROWS: RangeInclusive<usize> = 10..=100;

/// Value area shares, in percent, the settings and the chart's parameters accept.
pub const VA_PERCENT: RangeInclusive<u8> = 1..=100;

/// Lengths of a segment's fullest row, in percent of the segment's width, the settings and the
/// chart's parameters accept.
pub const WIDTH_PERCENT: RangeInclusive<u8> = 10..=100;

/// A length of a segment's fullest row in percent of the segment's width as a share (`30` is
/// `0.3`).
pub fn width_share(percent: u8) -> f32 {
    f32::from(percent) / 100.0
}

/// A share of a segment's width in whole percent, inside [`WIDTH_PERCENT`].
pub fn width_percent(share: f32) -> u8 {
    let (lo, hi) = (*WIDTH_PERCENT.start(), *WIDTH_PERCENT.end());
    if share.is_nan() {
        lo
    } else {
        (share * 100.0).round().clamp(f32::from(lo), f32::from(hi)) as u8
    }
}

/// Settings of the profile.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VpParams {
    /// Bars on the left of a swing point (at least 1)
    pub left: usize,
    /// Bars on the right of a swing point (at least 1); it is known `right` bars after it
    pub right: usize,
    /// Price rows of a segment (at least 1)
    pub rows: usize,
    /// Share of the row volume the value area holds, `0 < va_pct <= 1`
    pub va_pct: f64,
}

impl Default for VpParams {
    /// 20 bars on each side, 25 rows, a value area of 68 %.
    fn default() -> Self {
        Self {
            left: 20,
            right: 20,
            rows: 25,
            va_pct: 0.68,
        }
    }
}

impl VpParams {
    /// The value area's share in whole percent, inside [`VA_PERCENT`].
    pub fn va_percent(&self) -> u8 {
        let (lo, hi) = (*VA_PERCENT.start(), *VA_PERCENT.end());
        if self.va_pct.is_nan() {
            hi
        } else {
            (self.va_pct * 100.0).round().clamp(f64::from(lo), f64::from(hi)) as u8
        }
    }

    /// The same settings with a value area of `percent` (kept inside [`VA_PERCENT`]).
    pub fn with_va_percent(self, percent: u8) -> Self {
        let percent = percent.clamp(*VA_PERCENT.start(), *VA_PERCENT.end());
        Self {
            va_pct: f64::from(percent) / 100.0,
            ..self
        }
    }
}

/// A bar as the profile sees it: prices in ticks of one scale, volume in shares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VpBar {
    /// Highest price, in ticks
    pub high: i64,
    /// Lowest price, in ticks
    pub low: i64,
    /// Shares traded
    pub volume: u64,
}

/// A confirmed swing point.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pivot {
    /// Bar of the swing point
    pub index: usize,
    /// Bar at which it became known (`index + right`)
    pub confirm: usize,
    /// Highest high of its window
    pub high: bool,
    /// Lowest low of its window
    pub low: bool,
}

/// How a segment's rows are laid out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowMode {
    /// `rows` equal rows over the range
    Even,
    /// One row per tick, centred on the tick
    Tick,
}

/// The volume rows of a segment and their levels.
#[derive(Debug, Clone, PartialEq)]
pub struct SegmentRows {
    /// Layout of the rows
    pub mode: RowMode,
    /// Lowest low of the segment, in ticks
    pub lo: i64,
    /// Highest high of the segment, in ticks
    pub hi: i64,
    /// Bottom of row 0, in ticks (`lo`, or half a tick below it with one row per tick)
    pub base: f64,
    /// Height of a row, in ticks (1 with one row per tick)
    pub step: f64,
    /// Volume of each row from the bottom up (the touched-row split makes the sum exceed `volume`)
    pub row_vol: Vec<f64>,
    /// Row of the point of control
    pub poc_row: usize,
    /// Lowest row of the value area
    pub va_dn: usize,
    /// Highest row of the value area
    pub va_up: usize,
    /// Drawing level of the point of control: the middle of its row, in ticks
    pub poc: f64,
    /// Drawing level of the value area's top: the upper edge of `va_up`, in ticks
    pub vah: f64,
    /// Drawing level of the value area's bottom: the lower edge of `va_dn`, in ticks
    pub val: f64,
    /// Shares traded in the segment's bars
    pub volume: u64,
}

impl SegmentRows {
    /// Point of control, value-area high and value-area low as tick prices for display: the
    /// drawing levels rounded to the nearest tick with even rows; with one row per tick the
    /// ticks the rows are centred on (`lo + poc_row`, `lo + va_up`, `lo + va_dn`).
    pub fn levels_ticks(&self) -> (i64, i64, i64) {
        match self.mode {
            RowMode::Even => (
                self.poc.round() as i64,
                self.vah.round() as i64,
                self.val.round() as i64,
            ),
            RowMode::Tick => (
                self.lo + self.poc_row as i64,
                self.lo + self.va_up as i64,
                self.lo + self.va_dn as i64,
            ),
        }
    }
}

/// The bars `x1..=x2` between two swing points, or from the last one to the newest bar.
#[derive(Debug, Clone, PartialEq)]
pub struct Segment {
    /// First bar (a swing point)
    pub x1: usize,
    /// Last bar (the next swing point, or the newest bar of the developing segment)
    pub x2: usize,
    /// Bar at which the segment became known; `None` for the developing segment
    pub confirm: Option<usize>,
    /// Rows and levels; `None` when the segment has one bar, one price or no volume
    pub rows: Option<SegmentRows>,
}

/// Every swing point, every completed segment and the developing one.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Profiles {
    /// Confirmed swing points in ascending bar order
    pub pivots: Vec<Pivot>,
    /// Segments between two consecutive swing points, in ascending bar order
    pub segments: Vec<Segment>,
    /// From the last swing point to the newest bar, when the newest bar is after it
    pub developing: Option<Segment>,
}

impl Profiles {
    /// The segment bar `index` lies in: the developing segment, or the completed one to its
    /// right when the bar is a swing point that ends one segment and starts the next; `None`
    /// before the first swing point.
    pub fn segment_at(&self, index: usize) -> Option<&Segment> {
        let inside = |s: &&Segment| s.x1 <= index && index <= s.x2;
        self.developing
            .as_ref()
            .filter(inside)
            .or_else(|| self.segments.iter().rev().find(inside))
    }
}

/// Whether `values[i]` beats every other value within `left` before and `right` after it,
/// all of them among the first `confirmable`.
fn is_swing(
    values: &[i64],
    i: usize,
    left: usize,
    right: usize,
    confirmable: usize,
    beats: impl Fn(i64, i64) -> bool,
) -> bool {
    let known = confirmable.min(values.len());
    if i < left || i.checked_add(right).is_none_or(|end| end >= known) {
        return false;
    }
    (i - left..=i + right)
        .filter(|j| *j != i)
        .all(|j| beats(values[i], values[j]))
}

/// Whether bar `i` is a swing high among the first `confirmable` bars of `high`: `left` bars
/// before it and `right` bars after it exist there, and its high is strictly above each of
/// theirs.
pub fn is_swing_high(high: &[i64], i: usize, left: usize, right: usize, confirmable: usize) -> bool {
    is_swing(high, i, left, right, confirmable, |a, b| a > b)
}

/// Whether bar `i` is a swing low among the first `confirmable` bars of `low`: `left` bars
/// before it and `right` bars after it exist there, and its low is strictly below each of
/// theirs.
pub fn is_swing_low(low: &[i64], i: usize, left: usize, right: usize, confirmable: usize) -> bool {
    is_swing(low, i, left, right, confirmable, |a, b| a < b)
}

/// Swing points the first `confirmable` bars confirm, in ascending order; `left` and `right`
/// of 0 count as 1.
pub fn pivots(bars: &[VpBar], confirmable: usize, left: usize, right: usize) -> Vec<Pivot> {
    let (left, right) = (left.max(1), right.max(1));
    let high: Vec<i64> = bars.iter().map(|b| b.high).collect();
    let low: Vec<i64> = bars.iter().map(|b| b.low).collect();
    (0..bars.len())
        .filter_map(|i| {
            let (h, l) = (
                is_swing_high(&high, i, left, right, confirmable),
                is_swing_low(&low, i, left, right, confirmable),
            );
            (h || l).then_some(Pivot {
                index: i,
                confirm: i + right,
                high: h,
                low: l,
            })
        })
        .collect()
}

/// Rows of the bars `x1..=x2` with `rows` rows (at least 1) and a value area of `va_pct`;
/// `None` when the segment has one bar (or `x2` is not after `x1` or not a bar), one price or
/// no volume.
pub fn segment_rows(bars: &[VpBar], x1: usize, x2: usize, rows: usize, va_pct: f64) -> Option<SegmentRows> {
    if x2 <= x1 || x2 >= bars.len() {
        return None;
    }
    let span = &bars[x1..=x2];
    let lo = span.iter().map(|b| b.low).min()?;
    let hi = span.iter().map(|b| b.high).max()?;
    let volume = span.iter().fold(0u64, |acc, b| acc.saturating_add(b.volume));
    let delta = hi.checked_sub(lo)?;
    if delta <= 0 || volume == 0 {
        return None;
    }
    let rows = rows.max(1);
    let per_tick = u64::try_from(delta)
        .ok()
        .and_then(|d| d.checked_add(1))
        .is_some_and(|ticks| ticks <= rows as u64);
    let (mode, count) = if per_tick {
        (RowMode::Tick, delta as usize + 1)
    } else {
        (RowMode::Even, rows)
    };
    let (lo_f, delta_f, rows_f) = (lo as f64, delta as f64, count as f64);
    // Lower edge of row `r` (`r == count` gives the top of the last row).
    let edge = |r: usize| match mode {
        RowMode::Tick => lo_f - 0.5 + r as f64,
        RowMode::Even => lo_f + (r as f64 * delta_f) / rows_f,
    };
    let (base, step) = match mode {
        RowMode::Tick => (lo_f - 0.5, 1.0),
        RowMode::Even => (lo_f, delta_f / rows_f),
    };
    let top = count - 1;
    let mut row_vol = vec![0.0; count];
    for b in span {
        let (high, low) = (b.high as f64, b.low as f64);
        let share = if b.high == b.low {
            b.volume as f64
        } else {
            b.volume as f64 * step / (high - low)
        };
        for (r, v) in row_vol.iter_mut().enumerate() {
            let below_top = if r < top { low < edge(r + 1) } else { b.low <= hi };
            if high >= edge(r) && below_top {
                *v += share;
            }
        }
    }
    let (poc_row, va_dn, va_up) = value_area(&row_vol, va_pct);
    Some(SegmentRows {
        mode,
        lo,
        hi,
        base,
        step,
        poc: (edge(poc_row) + edge(poc_row + 1)) / 2.0,
        vah: edge(va_up + 1),
        val: edge(va_dn),
        row_vol,
        poc_row,
        va_dn,
        va_up,
        volume,
    })
}

/// `(poc_row, va_dn, va_up)` of a row histogram: the fullest row (the lowest of equal ones),
/// and the rows of the value area grown from it until they hold `va_pct` of the volume.
pub fn value_area(row_vol: &[f64], va_pct: f64) -> (usize, usize, usize) {
    let Some(top) = row_vol.len().checked_sub(1) else {
        return (0, 0, 0);
    };
    let poc = row_vol
        .iter()
        .enumerate()
        .fold(0, |best, (r, v)| if *v > row_vol[best] { r } else { best });
    let target = va_pct * row_vol.iter().sum::<f64>();
    let (mut dn, mut up, mut acc) = (poc, poc, row_vol[poc]);
    while acc < target && (dn > 0 || up < top) {
        let above = if up < top { row_vol[up + 1] } else { 0.0 };
        let below = if dn > 0 { row_vol[dn - 1] } else { 0.0 };
        if above == 0.0 && below == 0.0 {
            break;
        }
        if above >= below {
            up += 1;
            acc += above;
        } else {
            dn -= 1;
            acc += below;
        }
    }
    (poc, dn, up)
}

/// Swing points, completed segments and the developing segment of `bars`, of which the first
/// `confirmable` may confirm a swing point.
pub fn compute(bars: &[VpBar], confirmable: usize, p: &VpParams) -> Profiles {
    let pivots = pivots(bars, confirmable, p.left, p.right);
    let segment = |x1: usize, x2: usize, confirm: Option<usize>| Segment {
        x1,
        x2,
        confirm,
        rows: segment_rows(bars, x1, x2, p.rows, p.va_pct),
    };
    let segments = pivots
        .windows(2)
        .map(|w| segment(w[0].index, w[1].index, Some(w[1].confirm)))
        .collect();
    let developing = pivots
        .last()
        .filter(|last| bars.len() > last.index + 1)
        .map(|last| segment(last.index, bars.len() - 1, None));
    Profiles {
        pivots,
        segments,
        developing,
    }
}

/// Bars of `items` that may confirm a swing point: all of them, or all but the newest while it
/// is still forming.
pub fn confirmable(items: &[BarItem]) -> usize {
    match items.last() {
        Some(newest) if !newest.is_final => items.len() - 1,
        _ => items.len(),
    }
}

/// The bars of `items` in ticks of their largest price scale (of highs and lows), with that
/// scale (0 without bars); a high below its low is taken the other way round. `None` when a
/// price cannot be brought to the scale.
pub fn vp_bars(items: &[BarItem]) -> Option<(u8, Vec<VpBar>)> {
    let scale = items
        .iter()
        .flat_map(|b| [b.high.scale, b.low.scale])
        .max()
        .unwrap_or(0);
    let bars = items
        .iter()
        .map(|b| {
            let (high, low) = (b.high.rescale(scale)?.mantissa, b.low.rescale(scale)?.mantissa);
            Some(VpBar {
                high: high.max(low),
                low: high.min(low),
                volume: b.volume,
            })
        })
        .collect::<Option<Vec<VpBar>>>()?;
    Some((scale, bars))
}

/// Price value of a level of `ticks` ticks at `scale` (for drawing).
pub fn tick_value(ticks: f64, scale: u8) -> f64 {
    ticks / 10f64.powi(i32::from(scale))
}

#[cfg(test)]
mod tests {
    use kunlun_client::Price;

    use super::*;

    #[test]
    fn percentages_go_both_ways_inside_their_ranges() {
        let p = VpParams::default();
        assert_eq!(p.va_percent(), 68);
        assert_eq!(p.with_va_percent(70), VpParams { va_pct: 0.7, ..p });
        assert_eq!(
            (p.with_va_percent(0).va_percent(), p.with_va_percent(200).va_percent()),
            (1, 100)
        );
        assert_eq!(VpParams { va_pct: f64::NAN, ..p }.va_percent(), 100);
        assert_eq!(
            (width_share(30), width_percent(0.3), width_percent(width_share(55))),
            (0.3, 30, 55)
        );
        assert_eq!(
            (width_percent(0.01), width_percent(5.0), width_percent(f32::NAN)),
            (10, 100, 10)
        );
    }

    /// Bars of `(high, low, volume)`.
    fn bars(v: &[(i64, i64, u64)]) -> Vec<VpBar> {
        v.iter()
            .map(|&(high, low, volume)| VpBar { high, low, volume })
            .collect()
    }

    /// Bars of the highs and lows of the swing example, 100 shares each.
    fn swing_example() -> Vec<VpBar> {
        let high = [10, 12, 15, 13, 11, 9, 8, 10, 13, 16, 14, 12];
        let low = [8, 10, 13, 11, 9, 7, 5, 8, 11, 14, 12, 10];
        high.iter()
            .zip(low)
            .map(|(&high, low)| VpBar { high, low, volume: 100 })
            .collect()
    }

    fn params(side: usize, rows: usize) -> VpParams {
        VpParams {
            left: side,
            right: side,
            rows,
            va_pct: 0.68,
        }
    }

    /// `(x1, x2, confirm)` of every completed segment, and `(x1, x2)` of the developing one.
    type Ranges = (Vec<(usize, usize, Option<usize>)>, Option<(usize, usize)>);

    fn ranges(p: &Profiles) -> Ranges {
        (
            p.segments.iter().map(|s| (s.x1, s.x2, s.confirm)).collect(),
            p.developing.as_ref().map(|s| (s.x1, s.x2)),
        )
    }

    #[test]
    fn swing_points_bound_segments_once_confirmed() {
        let b = swing_example();
        let all = compute(&b, 12, &params(2, 25));
        let found: Vec<(usize, usize, bool, bool)> =
            all.pivots.iter().map(|p| (p.index, p.confirm, p.high, p.low)).collect();
        assert_eq!(
            found,
            vec![(2, 4, true, false), (6, 8, false, true), (9, 11, true, false)]
        );
        assert_eq!(ranges(&all), (vec![(2, 6, Some(8)), (6, 9, Some(11))], Some((9, 11))));

        // The newest bar still forming does not confirm: bar 9 would need bar 11.
        let forming = compute(&b, 11, &params(2, 25));
        assert_eq!(forming.pivots.iter().map(|p| p.index).collect::<Vec<_>>(), vec![2, 6]);
        assert_eq!(ranges(&forming), (vec![(2, 6, Some(8))], Some((6, 11))));

        let high: Vec<i64> = b.iter().map(|x| x.high).collect();
        assert!(is_swing_high(&high, 9, 2, 2, 12));
        assert!(!is_swing_high(&high, 9, 2, 2, 11));
        assert!(!is_swing_high(&high, 1, 2, 2, 12), "fewer than `left` bars before it");
        assert!(
            is_swing_high(&high, 9, 2, 2, 99),
            "confirmable beyond the bars counts the bars"
        );
        assert!(!is_swing_high(&high, 11, 2, 2, 99), "fewer than `right` bars after it");
        let low: Vec<i64> = b.iter().map(|x| x.low).collect();
        assert!(is_swing_low(&low, 6, 2, 2, 12));
        assert!(!is_swing_low(&low, 5, 2, 2, 12));
    }

    #[test]
    fn equal_highs_are_not_swing_points() {
        // Bars 1 and 2 share the highest high and the lows are all equal: no swing point, so
        // no segment and no developing segment.
        let b = bars(&[(1, 0, 10), (5, 0, 10), (5, 0, 10), (1, 0, 10)]);
        let p = compute(&b, 4, &params(1, 25));
        assert!(p.pivots.is_empty());
        assert!(p.segments.is_empty());
        assert_eq!(p.developing, None);
        assert_eq!(p.segment_at(2), None);
    }

    #[test]
    fn a_bar_both_high_and_low_bounds_once() {
        // Bar 1 has the window's highest high and lowest low; bar 3 is a swing high.
        let b = bars(&[(5, 3, 10), (10, 1, 10), (6, 2, 10), (8, 4, 10), (7, 3, 10)]);
        let p = compute(&b, 5, &params(1, 25));
        assert_eq!(
            p.pivots,
            vec![
                Pivot {
                    index: 1,
                    confirm: 2,
                    high: true,
                    low: true
                },
                Pivot {
                    index: 3,
                    confirm: 4,
                    high: true,
                    low: false
                }
            ]
        );
        assert_eq!(ranges(&p), (vec![(1, 3, Some(4))], Some((3, 4))));
        // A swing point between two segments belongs to the right one.
        assert_eq!(p.segment_at(0), None);
        assert_eq!(p.segment_at(1).map(|s| s.x1), Some(1));
        assert_eq!(p.segment_at(3).map(|s| (s.x1, s.confirm)), Some((3, None)));
        assert_eq!(p.segment_at(4).map(|s| s.x1), Some(3));
        assert_eq!(p.segment_at(5), None);
    }

    #[test]
    fn even_rows_split_each_bar_over_the_rows_it_touches() {
        let b = bars(&[(104, 100, 400), (103, 101, 200), (102, 102, 300), (108, 104, 100)]);
        let s = segment_rows(&b, 0, 3, 4, 0.68).unwrap();
        assert_eq!(
            (s.mode, s.lo, s.hi, s.base, s.step),
            (RowMode::Even, 100, 108, 100.0, 2.0)
        );
        assert_eq!(s.row_vol, vec![400.0, 700.0, 250.0, 50.0]);
        // Point of control row 1; 400 below beats 250 above, and 1,100 reaches 952.
        assert_eq!((s.poc_row, s.va_dn, s.va_up), (1, 0, 1));
        assert_eq!((s.poc, s.vah, s.val, s.volume), (103.0, 104.0, 100.0, 1000));
        assert_eq!(s.levels_ticks(), (103, 104, 100));
    }

    #[test]
    fn the_top_row_includes_the_highest_price() {
        let b = bars(&[
            (104, 100, 400),
            (103, 101, 200),
            (102, 102, 300),
            (108, 104, 100),
            (108, 108, 500),
        ]);
        let s = segment_rows(&b, 0, 4, 4, 0.68).unwrap();
        assert_eq!(s.row_vol, vec![400.0, 700.0, 250.0, 550.0]);
        // Down to 1,100 first (400 > 250), then up (250 > nothing) to 1,350 ≥ 1,292.
        assert_eq!((s.poc_row, s.va_dn, s.va_up), (1, 0, 2));
        assert_eq!((s.poc, s.vah, s.val, s.volume), (103.0, 106.0, 100.0, 1500));
    }

    #[test]
    fn a_narrow_range_gets_one_row_per_tick_and_ties_grow_upwards() {
        let b = bars(&[(1005, 1002, 300), (1004, 1004, 200), (1006, 1003, 600)]);
        let s = segment_rows(&b, 0, 2, 25, 0.68).unwrap();
        assert_eq!(
            (s.mode, s.base, s.step, s.row_vol.len()),
            (RowMode::Tick, 1001.5, 1.0, 5)
        );
        assert_eq!(s.row_vol, vec![100.0, 300.0, 500.0, 300.0, 200.0]);
        // 300 on both sides: up first (800), then 300 below beats 200 above (1,100 ≥ 952).
        assert_eq!((s.poc_row, s.va_dn, s.va_up), (2, 1, 3));
        assert_eq!((s.poc, s.vah, s.val, s.volume), (1004.0, 1005.5, 1002.5, 1100));
        // The texts name tradable prices: the ticks the rows are centred on.
        assert_eq!(s.levels_ticks(), (1004, 1005, 1003));
        // Five tick prices fit five rows one per tick, but not four.
        assert_eq!(segment_rows(&b, 0, 2, 5, 0.68).unwrap().mode, RowMode::Tick);
        assert_eq!(segment_rows(&b, 0, 2, 4, 0.68).unwrap().mode, RowMode::Even);
    }

    #[test]
    fn the_value_area_stops_at_empty_neighbours() {
        let b = bars(&[(100, 100, 30), (106, 106, 20)]);
        let s = segment_rows(&b, 0, 1, 3, 0.68).unwrap();
        assert_eq!((s.mode, s.step), (RowMode::Even, 2.0));
        assert_eq!(s.row_vol, vec![30.0, 0.0, 20.0]);
        assert_eq!((s.poc_row, s.va_dn, s.va_up), (0, 0, 0), "60 % is all it gets");
        assert_eq!(value_area(&[], 0.68), (0, 0, 0));
        assert_eq!(value_area(&[5.0], 0.68), (0, 0, 0));
        assert_eq!(
            value_area(&[2.0, 7.0, 7.0, 1.0], 1.0),
            (1, 0, 3),
            "the lowest of equal rows; all rows for 100 %"
        );
    }

    #[test]
    fn segments_without_volume_range_or_second_bar_have_no_rows() {
        assert_eq!(
            segment_rows(&bars(&[(101, 100, 0), (102, 101, 0)]), 0, 1, 25, 0.68),
            None,
            "no volume"
        );
        assert_eq!(
            segment_rows(&bars(&[(100, 100, 5), (100, 100, 5)]), 0, 1, 25, 0.68),
            None,
            "one price"
        );
        let b = bars(&[(101, 100, 5), (102, 101, 5)]);
        assert_eq!(segment_rows(&b, 1, 1, 25, 0.68), None, "one bar");
        assert_eq!(segment_rows(&b, 1, 0, 25, 0.68), None);
        assert_eq!(segment_rows(&b, 0, 2, 25, 0.68), None, "past the bars");

        // Such a segment keeps its bars.
        let flat = bars(&[(10, 10, 5), (10, 10, 5), (12, 12, 5), (10, 10, 5), (10, 10, 5)]);
        let p = compute(&flat, 5, &params(1, 25));
        assert_eq!(p.pivots.iter().map(|x| x.index).collect::<Vec<_>>(), vec![2]);
        let developing = p.developing.as_ref().unwrap();
        assert_eq!((developing.x1, developing.x2, developing.confirm), (2, 4, None));
        assert!(developing.rows.is_some(), "12 down to 10 is a range");
        let quiet = bars(&[(10, 10, 0), (12, 12, 0), (10, 10, 0), (10, 10, 0)]);
        let p = compute(&quiet, 4, &params(1, 25));
        assert_eq!(
            p.developing.as_ref().map(|s| (s.x1, s.x2, s.rows.is_none())),
            Some((1, 3, true))
        );
    }

    #[test]
    fn a_segment_counts_its_end_bars_and_the_developing_one_its_newest_bar() {
        let b = swing_example();
        let p = compute(&b, 12, &params(2, 4));
        let first = p.segments[0].rows.as_ref().unwrap();
        // Bars 2..=6: lows down to 5, highs up to 15.
        assert_eq!((first.lo, first.hi, first.volume), (5, 15, 500));
        let developing = p.developing.as_ref().unwrap().rows.as_ref().unwrap();
        assert_eq!((developing.lo, developing.hi, developing.volume), (10, 16, 300));
    }

    fn item(high: Price, low: Price, volume: u64, is_final: bool) -> BarItem {
        BarItem {
            bar_end_us: 0,
            open: low,
            high,
            low,
            close: high,
            volume,
            is_final,
        }
    }

    #[test]
    fn prices_of_mixed_scales_meet_at_the_largest() {
        let p = |m: i64, s: u8| Price::new(m, s).unwrap();
        let items = vec![
            item(p(1705, 2), p(1700, 2), 100, true),
            item(p(17_080, 3), p(17_010, 3), 200, true),
            item(p(1702, 2), p(1708, 2), 50, false),
        ];
        let (scale, b) = vp_bars(&items).unwrap();
        assert_eq!(scale, 3);
        assert_eq!(
            b,
            bars(&[(17_050, 17_000, 100), (17_080, 17_010, 200), (17_080, 17_020, 50)]),
            "a low above the high is swapped"
        );
        assert_eq!(confirmable(&items), 2, "the newest bar is forming");
        assert_eq!(confirmable(&items[..2]), 2);
        assert_eq!(confirmable(&[]), 0);
        assert_eq!(vp_bars(&[]), Some((0, vec![])));
        // A price too large for the largest scale gives nothing.
        let huge = vec![
            item(p(i64::MAX / 10, 0), p(1, 0), 1, true),
            item(p(1, 3), p(1, 3), 1, true),
        ];
        assert_eq!(vp_bars(&huge), None);
        assert_eq!(tick_value(170_050.0, 2), 1700.5);
    }

    #[test]
    fn defaults() {
        assert_eq!(
            VpParams::default(),
            VpParams {
                left: 20,
                right: 20,
                rows: 25,
                va_pct: 0.68
            }
        );
        // Fewer bars than one window: nothing.
        let few = vec![
            VpBar {
                high: 10,
                low: 9,
                volume: 1
            };
            30
        ];
        assert_eq!(compute(&few, 30, &VpParams::default()), Profiles::default());
    }
}
