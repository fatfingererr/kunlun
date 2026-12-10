//! Colours of the window's own panels; the trading App's colours are in its `theme`.

use egui::Color32;
use kunlun_trading_app::theme;

use crate::chan::messages::Speaker;

/// The character's own colour: a pale jade.
pub const CHAN: Color32 = Color32::from_rgb(120, 200, 170);

/// The colours offered for a drawing: two rows of eight that read on the chart's background, the
/// first of them the ones the properties window shows beside its colour button.
pub const SWATCHES: [Color32; 16] = [
    Color32::WHITE,
    Color32::from_gray(150),
    theme::SELL,
    theme::PENDING,
    theme::OK,
    CHAN,
    theme::FLAG,
    Color32::from_rgb(255, 160, 60),
    theme::BUY,
    Color32::from_rgb(255, 120, 170),
    Color32::from_rgb(230, 70, 230),
    Color32::from_rgb(60, 110, 255),
    Color32::from_rgb(70, 205, 220),
    Color32::from_rgb(170, 220, 70),
    Color32::from_rgb(255, 235, 60),
    Color32::from_rgb(170, 120, 80),
];
/// How many colours a row of [`SWATCHES`] has.
pub const SWATCH_ROW: usize = 8;

/// The colour of the name of a speaker in the message feed.
pub fn speaker(speaker: Speaker) -> Color32 {
    match speaker {
        Speaker::Announcement => theme::WARN,
        Speaker::Market => theme::SELL,
        Speaker::Chan => CHAN,
        Speaker::Player => Color32::LIGHT_GRAY,
        Speaker::Other => theme::FLAG,
        Speaker::Fill => theme::PENDING,
        Speaker::System => theme::HINT,
    }
}
