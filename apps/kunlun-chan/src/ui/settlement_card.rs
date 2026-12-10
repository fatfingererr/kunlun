//! What the left column tells of the player's day under their own figures: the tags of their
//! trades, the day's PnL by who made it, and the settlement once it was made.

use std::collections::BTreeMap;

use egui::{Color32, RichText, Ui};
use kunlun_client::Amount;
use kunlun_trading_app::theme;

use crate::chan::settlement::{self, signed, Buckets, DaySettlement};
use crate::chan::tags::Tag;
use crate::chan::view::AccountView;
use crate::i18n::ZH;

/// The colour of an amount: red for a gain, green for a loss, as the chart's candles.
pub fn amount_color(a: Amount) -> Option<Color32> {
    match a.0 {
        0 => None,
        v if v > 0 => Some(theme::PRICE_UP),
        _ => Some(theme::PRICE_DOWN),
    }
}

/// The tags counted today as one line: `追价 1　摊平 2`; `None` without any.
pub fn tags_line(tags: &BTreeMap<Tag, u32>) -> Option<String> {
    let parts: Vec<String> = Tag::ALL
        .iter()
        .filter_map(|t| tags.get(t).filter(|n| **n > 0).map(|n| format!("{} {n}", t.word())))
        .collect();
    (!parts.is_empty()).then(|| parts.join("　"))
}

/// The day's PnL of `view` in the four parts, at the latest prices.
pub fn live_buckets(view: &AccountView) -> Buckets {
    let closes = settlement::closes_of(view);
    settlement::buckets(&settlement::fills_of(view), &view.day_start, &|s| {
        closes.get(s).copied()
    })
}

/// A row of a label and a value at the right edge.
fn row(ui: &mut Ui, label: &str, value: &str, color: Option<Color32>) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).small());
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let text = RichText::new(value).small();
            ui.label(match color {
                Some(c) => text.color(c),
                None => text,
            });
        });
    });
}

/// The rows of the PnL in four parts.
fn bucket_rows(ui: &mut Ui, b: &Buckets) {
    for (label, value) in [
        (ZH.settle_total, b.total),
        (ZH.origin_chan, b.chan),
        (ZH.origin_player, b.player),
        (ZH.origin_other, b.other),
        (ZH.settle_carry, b.carry),
    ] {
        row(ui, label, &signed(value), amount_color(value));
    }
    ui.label(RichText::new(ZH.today_no_fees).small().color(theme::HINT));
}

/// Draws the tags line, the PnL by origin and the settlement under the player's figures.
pub fn show(ui: &mut Ui, view: Option<&AccountView>, tags: &BTreeMap<Tag, u32>, settlement: Option<&DaySettlement>) {
    if let Some(line) = tags_line(tags) {
        ui.label(RichText::new(ZH.today_tags).small().color(theme::HINT));
        ui.label(RichText::new(line).small());
    }
    if let Some(view) = view {
        ui.collapsing(ZH.today_by_origin, |ui| bucket_rows(ui, &live_buckets(view)));
    }
    match settlement {
        Some(s) => {
            ui.collapsing(ZH.settle_title, |ui| {
                for (label, value) in s.rows() {
                    row(ui, &label, &value, None);
                }
                if !s.unpriced.is_empty() {
                    ui.label(
                        RichText::new(format!("{}：{}", ZH.settle_unpriced, s.unpriced.join("、")))
                            .small()
                            .color(theme::HINT),
                    );
                }
                ui.label(RichText::new(ZH.settle_no_fees).small().color(theme::HINT));
            });
        }
        None => {
            ui.label(RichText::new(ZH.settle_pending).small().color(theme::HINT));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tags_line_lists_the_tags_with_a_count_in_the_order_of_the_card() {
        assert_eq!(tags_line(&BTreeMap::new()), None);
        let tags = BTreeMap::from([(Tag::AveragedDown, 2), (Tag::Chased, 1), (Tag::KeptStop, 0)]);
        assert_eq!(tags_line(&tags).as_deref(), Some("追价 1　摊平 2"));
    }

    #[test]
    fn a_gain_is_red_a_loss_is_green_and_nothing_has_no_colour() {
        assert_eq!(amount_color(Amount::from_units(5)), Some(theme::PRICE_UP));
        assert_eq!(amount_color(Amount::from_units(-5)), Some(theme::PRICE_DOWN));
        assert_eq!(amount_color(Amount::ZERO), None);
    }
}
