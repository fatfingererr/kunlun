//! The bull and bear bar under the attention tabs: the share of the last 12 completed bars'
//! volume that rose against the share that fell, a bar of both, and where the close lies against the
//! last value area. Without bars of the shown symbol there is no bar.

use egui::{Color32, Rect, Sense, Ui, Vec2};
use kunlun_client::BarItem;
use kunlun_trading_app::model::chart::ChartIndicators;
use kunlun_trading_app::theme;

use crate::app::ChanApp;
use crate::chan::bullbear::{bull_bear, BullBear, ZonePos};
use crate::i18n::ZH;

/// The height of the bar, in points.
pub const HEIGHT: f32 = 22.0;
/// The completed bars the bar counts.
pub const BARS: usize = 12;
/// The width of the bar of colours, in points.
const BAR_WIDTH: f32 = 160.0;

/// What the bar was last worked out from, and what it came to.
#[derive(Debug, Default)]
pub struct StripCache {
    key: Option<(String, usize, i64, bool)>,
    value: Option<BullBear>,
}

/// The words of the bar: `多 63%`, `空 37%` and where the close lies.
pub fn texts(bb: &BullBear) -> (String, String, Option<&'static str>) {
    let zone = match bb.zone {
        ZonePos::AboveVah => Some(ZH.zone_above),
        ZonePos::InValueArea => Some(ZH.zone_in),
        ZonePos::BelowVal => Some(ZH.zone_below),
        ZonePos::None => None,
    };
    (
        format!("{} {}%", ZH.bull, bb.bull_pct),
        format!("{} {}%", ZH.bear, 100 - bb.bull_pct),
        zone,
    )
}

/// The bar of the bars of `symbol`, kept while they do not change.
pub fn value(app: &ChanApp, cache: &mut StripCache, symbol: &str) -> Option<BullBear> {
    let state = app.chan.feed.bars_of(symbol)?;
    let bars: &[BarItem] = &state.bars;
    let last = bars.last()?;
    let key = (symbol.to_string(), bars.len(), last.bar_end_us, last.is_final);
    if cache.key.as_ref() != Some(&key) {
        let view = &app.trading.chart_view;
        let ind = ChartIndicators::of(bars, &view.vp, &view.tone);
        cache.value = bull_bear(bars, BARS, ind.as_ref());
        cache.key = Some(key);
    }
    cache.value
}

/// Draws the bar.
pub fn show(ui: &mut Ui, bb: &BullBear) {
    let (bull, bear, zone) = texts(bb);
    ui.horizontal_centered(|ui| {
        ui.colored_label(theme::PRICE_UP, bull);
        let (rect, _) = ui.allocate_exact_size(Vec2::new(BAR_WIDTH, 10.0), Sense::hover());
        let split = rect.left() + rect.width() * f32::from(bb.bull_pct) / 100.0;
        let painter = ui.painter();
        painter.rect_filled(
            Rect::from_min_max(rect.min, egui::pos2(split, rect.max.y)),
            2.0,
            theme::PRICE_UP,
        );
        painter.rect_filled(
            Rect::from_min_max(egui::pos2(split, rect.min.y), rect.max),
            2.0,
            theme::PRICE_DOWN,
        );
        ui.colored_label(theme::PRICE_DOWN, bear);
        if let Some(zone) = zone {
            ui.label(egui::RichText::new(format!("｜{zone}")).color(Color32::GRAY));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_words_of_the_bar_say_both_shares_and_the_zone() {
        let bb = BullBear {
            bull_pct: 63,
            zone: ZonePos::InValueArea,
        };
        assert_eq!(
            texts(&bb),
            ("多 63%".to_string(), "空 37%".to_string(), Some("价值区内"))
        );
        let bb = BullBear {
            bull_pct: 0,
            zone: ZonePos::None,
        };
        assert_eq!(texts(&bb), ("多 0%".to_string(), "空 100%".to_string(), None));
        for (zone, word) in [(ZonePos::AboveVah, "价值区上方"), (ZonePos::BelowVal, "价值区下方")] {
            assert_eq!(texts(&BullBear { bull_pct: 50, zone }).2, Some(word));
        }
    }
}
