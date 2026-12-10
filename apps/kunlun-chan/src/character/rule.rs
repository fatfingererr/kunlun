//! R, the risk of a position: what the character measures gains, losses and worry in. Pure: prices
//! stay [`Price`] decimals and are compared by value, never by float equality.
//!
//! One R is the entry minus a reference level under the value area ([`suggested_stop`]). The level
//! is a measure for her parameters and her face only: it is never told to her or to the player as
//! a stop, and no order is sent for it.

use std::collections::BTreeSet;

use kunlun_client::{BarItem, Price};
use kunlun_trading_app::model::chart::ChartIndicators;
use kunlun_trading_app::model::positions::shanghai_day;

use super::manifest::EmotionCfg;
use crate::chan::view::{AccountView, Holding};

/// How far the open of the day is from the previous close for a gap, in percent.
pub const GAP_PERCENT: i128 = 2;
/// The tick of an A-share price.
const TICK_DP: u8 = 2;
/// Without a reference level to measure the risk by, a holding is tense once it floats this far
/// below its cost, in percent.
pub const TENSE_FALLBACK_PCT: f64 = 5.0;

/// `a` and `b` as integers at the larger of their scales.
fn aligned(a: Price, b: Price) -> Option<(i128, i128, u8)> {
    let scale = a.scale.max(b.scale);
    let up = |p: Price| {
        10i128
            .checked_pow(u32::from(scale - p.scale))
            .and_then(|f| i128::from(p.mantissa).checked_mul(f))
    };
    Some((up(a)?, up(b)?, scale))
}

/// `a - b` as a number.
fn minus(a: Price, b: Price) -> Option<f64> {
    let (x, y, scale) = aligned(a, b)?;
    Some((x - y) as f64 / 10f64.powi(i32::from(scale)))
}

/// `p` as a number.
fn value(p: Price) -> f64 {
    p.mantissa as f64 / 10f64.powi(i32::from(p.scale))
}

/// The reference level of a symbol that R is measured from: the low of the value area of the last
/// completed segment, one tick (0.01) below. `None` without a completed segment that has rows.
pub fn suggested_stop(ind: &ChartIndicators) -> Option<Price> {
    let segment = ind.profiles.segments.iter().rev().find(|s| s.rows.is_some())?;
    let (_, _, val_ticks) = segment.rows.as_ref()?.levels_ticks();
    // The profile counts in ticks of 10^-scale; the level is a tick of 0.01 lower.
    let scale = ind.scale.max(TICK_DP);
    let level = i128::from(val_ticks).checked_mul(10i128.checked_pow(u32::from(scale - ind.scale))?)?;
    let one_tick = 10i128.checked_pow(u32::from(scale - TICK_DP))?;
    Price::new(i64::try_from(level.checked_sub(one_tick)?).ok()?, scale)
}

/// 1R of a position: the entry minus the reference level. `None` without a level, or when the
/// level is not below the entry.
pub fn r_unit(entry: Price, level: Option<Price>) -> Option<f64> {
    let r = minus(entry, level?)?;
    (r > 0.0).then_some(r)
}

/// How many R the move from `entry` to `exit` is, `r` being 1R.
pub fn r_multiple(entry: Price, exit: Price, r: f64) -> f64 {
    minus(exit, entry).map_or(0.0, |d| d / r)
}

/// Whether a holding is tense: it floats below minus `tense_loss_r` R, or its price is within
/// `tense_stop_fraction` of the risk above the reference level. Without a level below the cost,
/// only a floating loss of [`TENSE_FALLBACK_PCT`] percent counts.
pub fn is_tense(h: &Holding, level: Option<Price>, cfg: &EmotionCfg) -> bool {
    let (Some(entry), Some(last)) = (h.avg_cost, h.last) else {
        return false;
    };
    if h.qty <= 0 {
        return false;
    }
    let (Some(r), Some(level)) = (r_unit(entry, level), level) else {
        let loss_pct = minus(entry, last).map_or(0.0, |d| d * 100.0 / value(entry).max(f64::MIN_POSITIVE));
        return loss_pct >= TENSE_FALLBACK_PCT;
    };
    let floating_r = r_multiple(entry, last, r);
    let above_level = minus(last, level).map_or(f64::MAX, |d| d / r);
    floating_r < -cfg.tense_loss_r || above_level < cfg.tense_stop_fraction
}

/// The open of the day's first bar and the close before it: that of the bar before it, else
/// `prev_close`. `bars` are in ascending time; `day` is the Shanghai day, `YYYYMMDD`.
pub fn gap_inputs(bars: &[BarItem], day: u32, prev_close: Option<Price>) -> Option<(Price, Price)> {
    let day_of = |b: &BarItem| u64::try_from(b.bar_end_us).ok().and_then(shanghai_day);
    let first = bars.iter().position(|b| day_of(b) == Some(day))?;
    let prev = bars[..first].last().map(|b| b.close).or(prev_close)?;
    Some((bars[first].open, prev))
}

/// Whether the open is at least [`GAP_PERCENT`] percent away from the previous close.
pub fn gap_exceeds(open: Price, prev_close: Price) -> bool {
    let Some((o, p, _)) = aligned(open, prev_close) else {
        return false;
    };
    p > 0 && (o - p).abs() * 100 >= p * GAP_PERCENT
}

/// The symbols a gap was seen in, so that one gap is told once per symbol and day.
#[derive(Debug, Default)]
pub struct GapWatch {
    fired: BTreeSet<(String, u32)>,
}

impl GapWatch {
    /// Whether `symbol` opened with a gap on `day` that was not told yet; telling it is recorded.
    pub fn check(&mut self, symbol: &str, day: u32, open: Price, prev_close: Price) -> bool {
        if !gap_exceeds(open, prev_close) {
            return false;
        }
        self.fired.insert((symbol.to_string(), day))
    }

    /// Forgets everything.
    pub fn clear(&mut self) {
        self.fired.clear();
    }
}

/// Whether any holding of the account is tense; `levels` gives a symbol's reference level.
pub fn any_tense(view: &AccountView, levels: &dyn Fn(&str) -> Option<Price>, cfg: &EmotionCfg) -> bool {
    view.holdings.iter().any(|h| is_tense(h, levels(&h.symbol), cfg))
}

#[cfg(test)]
mod tests {
    use kunlun_client::BarItem;
    use kunlun_trading_app::model::volume_profile::{tick_value, VpParams};
    use kunlun_trading_app::model::volume_tone::ToneParams;

    use super::*;

    fn p(text: &str) -> Price {
        text.parse().unwrap()
    }

    fn holding(avg: &str, last: &str) -> Holding {
        Holding {
            symbol: "600519".to_string(),
            name: None,
            qty: 100,
            q_open: 100,
            sellable_today: 100,
            avg_cost: Some(p(avg)),
            last: Some(p(last)),
            prev_close: None,
            unrealized: None,
            has_target: false,
        }
    }

    fn bar(i: i64, high: &str, low: &str, volume: u64) -> BarItem {
        BarItem {
            bar_end_us: 1_700_000_000_000_000 + i * 300_000_000,
            open: p(low),
            high: p(high),
            low: p(low),
            close: p(high),
            volume,
            is_final: true,
        }
    }

    #[test]
    fn suggested_stop_is_the_last_completed_segments_low_of_value_area_minus_one_tick() {
        let vp = VpParams {
            left: 1,
            right: 1,
            rows: 4,
            va_pct: 0.68,
        };
        // A swing high at bar 2, a swing low at bar 5 and a swing high at bar 8.
        let bars: Vec<BarItem> = [
            ("10.00", "9.00"),
            ("11.00", "10.00"),
            ("12.00", "11.00"),
            ("11.00", "10.00"),
            ("10.00", "9.00"),
            ("9.50", "8.00"),
            ("10.50", "9.00"),
            ("11.50", "10.00"),
            ("12.50", "11.00"),
            ("12.00", "11.00"),
            ("11.50", "10.50"),
        ]
        .iter()
        .enumerate()
        .map(|(i, (h, l))| bar(i as i64, h, l, 1000 + 100 * i as u64))
        .collect();
        let ind = ChartIndicators::of(&bars, &vp, &ToneParams::default()).unwrap();
        let last = ind
            .profiles
            .segments
            .iter()
            .rev()
            .find(|s| s.rows.is_some())
            .expect("a completed segment");
        let (_, _, val) = last.rows.as_ref().unwrap().levels_ticks();
        let level = suggested_stop(&ind).unwrap();
        assert_eq!(level.scale, 2);
        let expected = tick_value(val as f64, ind.scale) - 0.01;
        assert!((value(level) - expected).abs() < 1e-9, "{level} vs {expected}");
        // The level lies at most one tick below the segment's range and inside its price range.
        let (lo, hi) = (
            value(Price::new(last.rows.as_ref().unwrap().lo, ind.scale).unwrap()),
            13.0,
        );
        assert!(value(level) >= lo - 0.01 - 1e-9 && value(level) < hi, "{level}");

        // Without a completed segment there is no suggestion.
        let few: Vec<BarItem> = bars.iter().take(2).cloned().collect();
        let ind = ChartIndicators::of(&few, &vp, &ToneParams::default()).unwrap();
        assert_eq!(suggested_stop(&ind), None);
    }

    #[test]
    fn the_suggested_stop_keeps_the_scale_of_the_profile() {
        // A profile of three-decimal ticks: the level is 0.01 below, written with three decimals.
        let ind = ChartIndicators {
            scale: 3,
            profiles: kunlun_trading_app::model::volume_profile::Profiles {
                pivots: vec![],
                segments: vec![kunlun_trading_app::model::volume_profile::Segment {
                    x1: 0,
                    x2: 3,
                    confirm: Some(4),
                    rows: Some(kunlun_trading_app::model::volume_profile::SegmentRows {
                        mode: kunlun_trading_app::model::volume_profile::RowMode::Tick,
                        lo: 10_000,
                        hi: 10_500,
                        base: 9_999.5,
                        step: 1.0,
                        row_vol: vec![],
                        poc_row: 250,
                        va_dn: 100,
                        va_up: 400,
                        poc: 10_250.0,
                        vah: 10_400.5,
                        val: 10_099.5,
                        volume: 1,
                    }),
                }],
                developing: None,
            },
            tones: vec![],
        };
        // VAL is the tick 10_100 = 10.100; one tick of 0.01 below is 10.090.
        assert_eq!(suggested_stop(&ind), Some(Price::new(10_090, 3).unwrap()));
    }

    #[test]
    fn r_unit_is_none_when_the_level_is_not_below_the_entry() {
        let entry = p("10.00");
        assert_eq!(r_unit(entry, Some(p("9.50"))), Some(0.5));
        assert_eq!(r_unit(entry, Some(p("9.00"))), Some(1.0));
        assert_eq!(r_unit(entry, None), None);
        assert_eq!(r_unit(entry, Some(p("10.00"))), None, "a level at the entry");
        assert_eq!(r_unit(entry, Some(p("10.50"))), None, "a level above the entry");
        // Prices of different scales are compared by value.
        assert_eq!(r_unit(p("10"), Some(p("9.5"))), Some(0.5));
        assert_eq!(r_unit(p("10.000"), Some(p("9.50"))), Some(0.5));
        assert_eq!(r_multiple(entry, p("11.00"), 0.5), 2.0);
        assert_eq!(r_multiple(entry, p("9.75"), 0.5), -0.5);
    }

    #[test]
    fn is_tense_below_minus_one_r_or_near_the_reference_level() {
        let cfg = EmotionCfg::default();
        let level = Some(p("9.00")); // 1R = 1.00 from the entry 10.00
        let tense = |last: &str| is_tense(&holding("10.00", last), level, &cfg);
        assert!(!tense("10.00"));
        assert!(!tense("9.67"), "0.67 R above the level is not near it");
        assert!(!tense("9.34"), "just above a third of the risk");
        assert!(tense("9.33"), "within a third of the risk above the level");
        assert!(tense("9.00"), "at the level");
        assert!(tense("8.50"), "below the level");
        assert!(!tense("11.00"));
        // The loss in R alone, with a level that is not near enough to count.
        let wide = EmotionCfg {
            tense_stop_fraction: 0.0,
            tense_loss_r: 0.5,
            ..cfg
        };
        assert!(!is_tense(&holding("10.00", "9.51"), level, &wide));
        assert!(is_tense(&holding("10.00", "9.49"), level, &wide));
        assert!(!is_tense(&holding("10.00", "9.40"), Some(p("8.00")), &cfg));
        assert!(is_tense(&holding("10.00", "9.40"), Some(p("9.30")), &cfg));
        // No level below the cost: only a floating loss of 5 % counts.
        assert!(!is_tense(&holding("10.00", "9.51"), None, &cfg));
        assert!(is_tense(&holding("10.00", "9.50"), None, &cfg));
        assert!(!is_tense(&holding("10.00", "9.51"), Some(p("10.50")), &cfg));
        // Nothing to compare, or not long: not tense.
        let mut h = holding("10.00", "5.00");
        h.last = None;
        assert!(!is_tense(&h, level, &cfg));
        let mut h = holding("10.00", "5.00");
        h.qty = 0;
        assert!(!is_tense(&h, level, &cfg));
    }

    #[test]
    fn the_gap_of_two_percent_at_the_open_fires_once_per_symbol_per_day() {
        assert!(gap_exceeds(p("10.20"), p("10.00")));
        assert!(gap_exceeds(p("9.80"), p("10.00")));
        assert!(!gap_exceeds(p("10.19"), p("10.00")));
        assert!(!gap_exceeds(p("9.81"), p("10.00")));
        assert!(
            gap_exceeds(p("102"), p("100.00")),
            "prices of other scales compare by value"
        );
        assert!(!gap_exceeds(p("10"), p("0")), "no previous close to measure by");
        let mut watch = GapWatch::default();
        assert!(!watch.check("600519", 20261208, p("10.10"), p("10.00")));
        assert!(watch.check("600519", 20261208, p("10.30"), p("10.00")));
        assert!(!watch.check("600519", 20261208, p("10.30"), p("10.00")), "told once");
        assert!(watch.check("000001", 20261208, p("9.00"), p("10.00")), "another symbol");
        assert!(watch.check("600519", 20261209, p("10.30"), p("10.00")), "another day");
        watch.clear();
        assert!(watch.check("600519", 20261208, p("10.30"), p("10.00")));
    }

    #[test]
    fn the_gap_is_read_from_the_first_bar_of_the_day_and_the_bar_before_it() {
        // China time is UTC+8: 09:35 is 01:35 UTC and 15:00 is 07:00 UTC.
        let utc = |day: &str, time: &str| {
            let t = chrono::NaiveDateTime::parse_from_str(&format!("{day} {time}"), "%Y-%m-%d %H:%M").unwrap();
            t.and_utc().timestamp_micros()
        };
        let mk = |end: i64, open: &str, close: &str| BarItem {
            bar_end_us: end,
            open: p(open),
            high: p("99"),
            low: p("1"),
            close: p(close),
            volume: 1,
            is_final: true,
        };
        let bars = vec![
            mk(utc("2026-12-07", "01:30"), "10.00", "10.05"),
            mk(utc("2026-12-07", "07:00"), "10.05", "10.00"),
            mk(utc("2026-12-08", "01:35"), "10.30", "10.40"),
            mk(utc("2026-12-08", "01:40"), "10.40", "10.50"),
        ];
        assert_eq!(gap_inputs(&bars, 20261208, None), Some((p("10.30"), p("10.00"))));
        assert_eq!(gap_inputs(&bars, 20261209, None), None, "no bar of that day yet");
        assert_eq!(gap_inputs(&bars, 20261207, None), None, "nothing before the first bar");
        assert_eq!(
            gap_inputs(&bars, 20261207, Some(p("9.90"))),
            Some((p("10.00"), p("9.90")))
        );
        assert_eq!(gap_inputs(&[], 20261208, Some(p("9.90"))), None);
    }

    #[test]
    fn any_tense_looks_at_every_holding_with_its_own_level() {
        let cfg = EmotionCfg::default();
        let mut second = holding("20.00", "19.00");
        second.symbol = "000001".to_string();
        let mut view = AccountView {
            holdings: vec![holding("10.00", "10.20"), second],
            ..AccountView::default()
        };
        let levels = |s: &str| match s {
            "000001" => Some(p("19.50")),
            _ => None,
        };
        assert!(any_tense(&view, &levels, &cfg), "the second is below its level");
        view.holdings.pop();
        assert!(!any_tense(&view, &levels, &cfg));
        view.holdings.clear();
        assert!(!any_tense(&view, &levels, &cfg));
    }
}
