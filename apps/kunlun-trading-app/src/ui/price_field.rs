//! A price field with its arrows: the price, and right of it `▲ 0.01 ▼`. The arrows move the price
//! by the number between them, which the user types and which is kept per market
//! ([`crate::model::price_step`]). The new order form and the replace form use it.

use egui::{Align, Button, Response, TextEdit, Ui};
use kunlun_client::{Market, Price};

use super::field_row;
use crate::i18n::Texts;
use crate::model::input::{parse_price, CNA_PRICE_SCALE};
use crate::model::price_step::{fit, moved, tick_of, PriceSteps};

/// Width of the field of the step.
const STEP_WIDTH: f32 = 56.0;

/// Where the arrows start while the field holds no price.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Start {
    /// The first click puts this price into the field
    At(Price),
    /// The first click moves this price
    From(Price),
}

/// The price after a click on an arrow: the one in the field (`typed`) moved by `step`, or the one
/// the field starts with; `None` while there is neither.
fn after_click(typed: Option<Price>, start: Option<Start>, (step, tick): (Price, Price), up: bool) -> Option<Price> {
    match (typed, start) {
        (Some(price), _) | (None, Some(Start::From(price))) => Some(moved(price, step, tick, up)),
        (None, Some(Start::At(price))) => Some(price.rescale(tick.scale).unwrap_or(price)),
        (None, None) => None,
    }
}

/// Draws `value`, the price of `symbol`, over the width left, with the arrows at its right;
/// `step_text` is the text of the step's field. Returns the response of the price's field.
///
/// The step shown is the one of the symbol's market fitted to its tick, A-shares' while the symbol is
/// not recognised, which turns the arrows off; so does a field without a price and nothing to start
/// from. What is typed as the step counts as soon as it is a number, and is written as it is used once
/// the field is left.
pub(super) fn price_field(
    ui: &mut Ui,
    t: &Texts,
    (value, hint): (&mut String, &str),
    (steps, step_text): (&mut PriceSteps, &mut String),
    (symbol, start): (&str, Option<Start>),
) -> Response {
    let known = tick_of(symbol);
    let cna_tick = Price::new(1, CNA_PRICE_SCALE).unwrap_or(Price::ZERO);
    let (market, tick) = known.unwrap_or((Market::CnA, cna_tick));
    let mut click = None;
    let typed = parse_price(value).ok();
    let usable = known.is_some() && (typed.is_some() || (value.trim().is_empty() && start.is_some()));
    let field = field_row(ui, |ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        if arrow(ui, t, usable, false) {
            click = Some(false);
        }
        let id = ui.id().with("price_step");
        if !ui.memory(|m| m.has_focus(id)) {
            *step_text = steps.step(market, tick).to_string();
        }
        let most = fit(Price::new(i64::MAX, tick.scale).unwrap_or(tick), tick);
        let edit = ui
            .add(
                TextEdit::singleline(step_text)
                    .id(id)
                    .char_limit(10)
                    .horizontal_align(Align::Center)
                    .desired_width(STEP_WIDTH),
            )
            .on_hover_text(
                t.price_step_hint
                    .replace("{min}", &tick.to_string())
                    .replace("{max}", &most.to_string()),
            );
        if edit.changed() {
            steps.type_step(market, tick, step_text);
        }
        if arrow(ui, t, usable, true) {
            click = Some(true);
        }
        ui.add_space(4.0);
        ui.add(
            TextEdit::singleline(value)
                .hint_text(hint)
                .desired_width(ui.available_width()),
        )
    });
    if let Some(price) = click.and_then(|up| after_click(typed, start, (steps.step(market, tick), tick), up)) {
        *value = price.to_string();
    }
    field
}

/// Draws the arrow up or down; whether it was clicked.
fn arrow(ui: &mut Ui, t: &Texts, usable: bool, up: bool) -> bool {
    let (sign, hint) = if up { ("▲", t.price_up) } else { ("▼", t.price_down) };
    ui.add_enabled(usable, Button::new(sign).small())
        .on_hover_text(hint)
        .on_disabled_hover_text(t.price_step_off)
        .clicked()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn px(text: &str) -> Price {
        text.parse().unwrap()
    }

    #[test]
    fn a_click_moves_the_price_typed_or_starts_from_the_one_given() {
        let grid = (px("0.05"), px("0.01"));
        let click = |typed: Option<&str>, start, up| after_click(typed.map(px), start, grid, up).map(|p| p.to_string());
        let latest = Some(Start::At(px("24.9")));
        assert_eq!(click(Some("25"), latest, true).as_deref(), Some("25.05"));
        assert_eq!(click(Some("25"), latest, false).as_deref(), Some("24.95"));
        // An empty field: the latest price as it is, or the order's price moved at once.
        assert_eq!(click(None, latest, true).as_deref(), Some("24.90"));
        assert_eq!(
            click(None, Some(Start::From(px("24.9"))), false).as_deref(),
            Some("24.85")
        );
        assert_eq!(click(None, None, true), None);
    }
}
