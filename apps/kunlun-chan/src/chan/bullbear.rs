//! The bull and bear bar above the chart, worked out from the bars alone: the share of the volume
//! of the last completed bars that rose, and where the last close lies against the value area of
//! the last completed segment. It says nothing the bars do not.

use std::cmp::Ordering;

use kunlun_client::BarItem;
use kunlun_trading_app::model::chart::ChartIndicators;

use super::signals::levels;

/// Where the last close lies against the value area `[L₁, H₁]` of the last completed segment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZonePos {
    /// Above the top of the value area
    AboveVah,
    /// Inside it, the ends included
    InValueArea,
    /// Under its bottom
    BelowVal,
    /// There is no completed segment
    None,
}

/// The bar's two figures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BullBear {
    /// The share of the volume that rose, in percent, rounded
    pub bull_pct: u8,
    /// Where the close lies
    pub zone: ZonePos,
}

/// The bars of the bar: the completed bars among `bars`, the newest `n` of them.
fn recent(bars: &[BarItem], n: usize) -> Vec<&BarItem> {
    let done: Vec<&BarItem> = bars.iter().filter(|b| b.is_final).collect();
    done[done.len().saturating_sub(n)..].to_vec()
}

/// The bar over the last `n` completed bars of `bars`; `None` without a completed bar or without
/// volume. A bar that closed at or above its open counts as rising.
pub fn bull_bear(bars: &[BarItem], n: usize, ind: Option<&ChartIndicators>) -> Option<BullBear> {
    let last = recent(bars, n);
    let total: u128 = last.iter().map(|b| u128::from(b.volume)).sum();
    if total == 0 {
        return None;
    }
    let up: u128 = last
        .iter()
        .filter(|b| b.close.cmp_value(&b.open) != Ordering::Less)
        .map(|b| u128::from(b.volume))
        .sum();
    let bull_pct = u8::try_from((up * 100 + total / 2) / total).unwrap_or(100);
    let zone = match (ind.and_then(|i| levels(i).0), last.last()) {
        (Some(l), Some(bar)) => {
            if bar.close.cmp_value(&l.vah) == Ordering::Greater {
                ZonePos::AboveVah
            } else if bar.close.cmp_value(&l.val) == Ordering::Less {
                ZonePos::BelowVal
            } else {
                ZonePos::InValueArea
            }
        }
        _ => ZonePos::None,
    };
    Some(BullBear { bull_pct, zone })
}

#[cfg(test)]
mod tests {
    use kunlun_client::Price;
    use kunlun_trading_app::model::volume_profile::VpParams;
    use kunlun_trading_app::model::volume_tone::ToneParams;

    use super::*;

    fn px(text: &str) -> Price {
        text.parse().unwrap()
    }

    fn bar(i: i64, open: &str, close: &str, volume: u64, is_final: bool) -> BarItem {
        BarItem {
            bar_end_us: 1_800_000_000_000_000 + i * 300_000_000,
            open: px(open),
            high: px(open.max(close)),
            low: px(open.min(close)),
            close: px(close),
            volume,
            is_final,
        }
    }

    #[test]
    fn bull_bear_counts_up_volume_over_the_last_twelve_bars_and_places_the_close_in_the_value_area() {
        // Fourteen completed bars and a forming one. The first two are outside the twelve; of the
        // twelve, the rising ones (a flat bar rises) hold 700 of 1,200 shares.
        let mut bars: Vec<BarItem> = Vec::new();
        for i in 0..14 {
            bars.push(bar(i, "10.00", "9.90", 5_000, true));
        }
        for (k, (open, close, volume)) in [
            ("10.00", "10.10", 100),
            ("10.00", "9.90", 100),
            ("10.00", "10.00", 100),
            ("10.00", "9.90", 100),
            ("10.00", "10.20", 100),
            ("10.00", "9.80", 100),
            ("10.00", "10.30", 100),
            ("10.00", "9.70", 100),
            ("10.00", "10.40", 100),
            ("10.00", "9.60", 100),
            ("10.00", "10.50", 100),
            ("10.00", "9.50", 100),
        ]
        .into_iter()
        .enumerate()
        {
            bars[2 + k] = bar(2 + k as i64, open, close, volume, true);
        }
        bars.push(bar(14, "10.00", "10.10", 9_999, false));
        let bb = bull_bear(&bars, 12, None).unwrap();
        // Rising: 10.10, 10.00, 10.20, 10.30, 10.40, 10.50 = 600 of 1,200 shares.
        assert_eq!(bb.bull_pct, 50);
        assert_eq!(bb.zone, ZonePos::None, "no segment, no zone");
        // All rising is 100 and all falling is 0.
        let up: Vec<BarItem> = (0..3).map(|i| bar(i, "10.00", "10.10", 10, true)).collect();
        assert_eq!(bull_bear(&up, 12, None).unwrap().bull_pct, 100);
        let down: Vec<BarItem> = (0..3).map(|i| bar(i, "10.00", "9.90", 10, true)).collect();
        assert_eq!(bull_bear(&down, 12, None).unwrap().bull_pct, 0);
        // A share that does not divide is rounded: 2 of 3 equal bars is 67.
        let mixed = vec![
            bar(0, "10.00", "10.10", 10, true),
            bar(1, "10.00", "10.10", 10, true),
            bar(2, "10.00", "9.90", 10, true),
        ];
        assert_eq!(bull_bear(&mixed, 12, None).unwrap().bull_pct, 67);
        // Nothing to say without a completed bar or without volume.
        assert!(bull_bear(&[], 12, None).is_none());
        assert!(bull_bear(&[bar(0, "10.00", "10.10", 10, false)], 12, None).is_none());
        assert!(bull_bear(&[bar(0, "10.00", "10.10", 0, true)], 12, None).is_none());
    }

    #[test]
    fn the_zone_follows_the_last_close_against_the_value_area_of_the_last_segment() {
        // A day that swings up and down gives segments with volume rows.
        let mut bars = Vec::new();
        let path = [
            10.0, 10.2, 10.4, 10.6, 10.8, 11.0, 10.8, 10.6, 10.4, 10.2, 10.0, 10.2, 10.4, 10.6, 10.8, 11.0, 10.8, 10.6,
            10.4, 10.2,
        ];
        for (i, c) in path.iter().enumerate() {
            let (open, close) = (if i == 0 { *c } else { path[i - 1] }, *c);
            bars.push(bar(
                i as i64,
                &format!("{open:.2}"),
                &format!("{close:.2}"),
                1_000,
                true,
            ));
        }
        let ind = ChartIndicators::of(&bars, &VpParams::default(), &ToneParams::default());
        let l1 = ind.as_ref().and_then(|i| levels(i).0);
        let Some(l1) = l1 else {
            // The swing detection found no completed segment in this path: the zone is unknown.
            assert_eq!(bull_bear(&bars, 12, ind.as_ref()).unwrap().zone, ZonePos::None);
            return;
        };
        for (close, zone) in [
            (l1.vah, ZonePos::InValueArea),
            (l1.val, ZonePos::InValueArea),
            (px("99.00"), ZonePos::AboveVah),
            (px("0.01"), ZonePos::BelowVal),
        ] {
            let mut moved = bars.clone();
            let last = moved.last_mut().unwrap();
            last.close = close;
            assert_eq!(bull_bear(&moved, 12, ind.as_ref()).unwrap().zone, zone, "{close}");
        }
    }
}
