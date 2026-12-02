//! New order form: symbol, side, decimal price (nothing under it while it is valid, only its
//! errors), and quantity: in lots for an A-share symbol (labelled so, with
//! the shares it is sent as and the whole-lot rule of buys as hints; a quantity typed for
//! another market is cleared when an A-share symbol is recognised, and the other way round),
//! in units otherwise. The market is always detected from the symbol
//! (the request leaves it to the server), and every order is a limit order valid for the day
//! (ROD, `TimeInForce::Day`), so the form has no market, order type or time in force choice. The server assigns the ClOrdID; the form shows the request's `client_ref`
//! once the order is sent.
//!
//! # The instrument master
//!
//! With the daily instrument master held ([`crate::model::instruments`]) the symbol field, which
//! keeps its label and takes a code, also searches: digits list the codes they start, Chinese text
//! the names it is part of, at most 20, each as `贵州茅台 (600519) · 上证主板`
//! ([`suggestion_text`]). Up and Down move the highlight, Enter or a click puts the code into the
//! field, Escape or a click elsewhere closes the list. A name typed is no symbol, so the field's
//! charset error stays quiet while the list searches (`商品档中没有符合的名称` when nothing matches).
//!
//! The form keeps to the fields: the symbol's name, board and market, its latest price (the
//! chart's header shows it), the tick of A-share prices, the previous close and the price limits
//! are not written under them. What remains under the symbol are warnings only
//! ([`symbol_line`]): the badges that warn (`ST`, `*ST`, `停牌`, `待上市`, `退市整理`, and
//! `暂不支持交易` for a board not traded here), `商品档中没有此代码` for a six-digit code the master
//! does not list, `商品档中没有符合的名称` for a name nothing matches. Under the price,
//! `超出涨跌停，交易所将拒单` in the warning colour for a limit price outside today's limits (not
//! while the master held is not today's on a trading day). Nothing of it blocks an order. Without
//! the master there is no search and no warning of either kind.
//!
//! The price shows no wire form; under it stand only its errors: not a number, not above 0, and
//! for an A-share symbol `不符合最小变动单位 0.01，将被拒单` for a price off the 0.01 tick
//! ([`on_cna_tick`], which the server rejects). That one warns without blocking, like the limits.
//!
//! # Side and quantity shortcuts
//!
//! The form sits on a background of the side picked, dark red for buy and dark blue for sell
//! ([`theme::order_bg`]); the two sides are written in bold bright red and bright blue. `L` picks
//! buy and `S` sell while no text field takes the keyboard ([`TradingApp::take_side_keys`]).
//!
//! Under the quantity of an A-share symbol six buttons, `100%` `50%` `30%` `25%` `20%` `10%`, put that
//! share of the target quantity of the symbol's plan for today into the field, in whole lots cut
//! down ([`crate::model::qty_shortcuts`]); hovering names the base (`按今日计划的目标数量 18 手计算`).
//! Without a plan for today, or without a mark, they are off and say why.

use egui::{Button, Color32, Frame, Grid, Key, Margin, Modifiers, RichText, ScrollArea, TextEdit, Ui};
use kunlun_client::i18n::instrument_flag_labels;
use kunlun_client::{instrument_label, Board, Describe, Flags, InstrumentItem, InstrumentStatus, Lang, Market, Side};

use super::{error, feedback, field_check, hint};
use crate::app::TradingApp;
use crate::i18n::Texts;
use crate::model::input::{check_symbol, on_cna_tick, parse_price, symbol_hint, OrderForm};
use crate::model::instruments::{price_hints, InstrumentBook, Lookup};
use crate::model::market::market_symbol;
use crate::model::qty_shortcuts::{lots_at, BaseOff, QTY_SHORTCUTS};
use crate::model::timefmt::now_us;
use crate::theme;

/// Height of the suggestion list before it scrolls.
const SUGGESTIONS_HEIGHT: f32 = 240.0;

/// Whether `text` searches names: it has a character outside ASCII.
fn name_query(text: &str) -> bool {
    !text.trim().is_ascii()
}

/// `贵州茅台 (600519) · 上证主板`: a suggestion of the symbol field.
pub(crate) fn suggestion_text(lang: Lang, item: &InstrumentItem) -> String {
    let label = instrument_label(&item.symbol, Some(&item.name));
    match item.board() {
        Some(b) => format!("{label} · {}", b.describe(lang)),
        None => label,
    }
}

/// What the symbol field suggests for its text: the instrument master's matches, none when the
/// text is already the code of the only match.
pub(crate) fn suggestions<'a>(book: &'a InstrumentBook, text: &str) -> Vec<&'a InstrumentItem> {
    let found = book.search(text);
    match found.as_slice() {
        [only] if only.symbol == text.trim() => Vec::new(),
        _ => found,
    }
}

/// One badge of a listed symbol: its text and whether it warns (risk, suspension, not traded here).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Badge {
    pub text: &'static str,
    pub warns: bool,
}

/// The badges of `item`: its trading status when not normal (`停牌`, `待上市`), its flags but the
/// missing price limit (the price hints say that), and `暂不支持交易` on a board not traded here.
pub(crate) fn badges(t: &Texts, lang: Lang, item: &InstrumentItem) -> Vec<Badge> {
    let mut out = Vec::new();
    if let Some(s) = item.status().filter(|s| *s != InstrumentStatus::Normal) {
        out.push(Badge {
            text: s.describe(lang),
            warns: true,
        });
    }
    let risky: Vec<&str> = [Flags::RISK_WARNING, Flags::DELISTING_RISK, Flags::DELISTING_PERIOD]
        .into_iter()
        .flat_map(|f| instrument_flag_labels(f, lang))
        .collect();
    // `*ST` stands alone for a share that also carries the risk warning.
    for text in instrument_flag_labels(item.flags.without(Flags::NO_LIMIT), lang) {
        out.push(Badge {
            text,
            warns: risky.contains(&text),
        });
    }
    if item.board() == Some(Board::Bse) {
        out.push(Badge {
            text: t.inst_unsupported,
            warns: true,
        });
    }
    out
}

/// What the line under the symbol field warns of: the badges of a listed symbol that warn (risk,
/// suspension, a board not traded here), and a warning (a code not listed, a name nothing matches).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct SymbolLine {
    pub badges: Vec<&'static str>,
    pub warning: Option<&'static str>,
}

/// The line under the symbol field for its text `input` with the instrument master `book`.
pub(crate) fn symbol_line(t: &Texts, lang: Lang, book: &InstrumentBook, input: &str) -> SymbolLine {
    if book.set().is_some() && name_query(input) {
        let warning = book.search(input).is_empty().then_some(t.inst_no_match);
        return SymbolLine {
            warning,
            ..SymbolLine::default()
        };
    }
    // Any six digits are looked up: the master also lists boards whose codes are no tradable shape.
    let code = input.trim();
    let lookup = if code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit()) {
        book.lookup(code)
    } else {
        Lookup::NoMaster
    };
    match lookup {
        Lookup::Found(item) => SymbolLine {
            badges: badges(t, lang, item)
                .into_iter()
                .filter(|b| b.warns)
                .map(|b| b.text)
                .collect(),
            warning: None,
        },
        Lookup::NotListed if market_symbol(input).is_some() => SymbolLine {
            badges: Vec::new(),
            warning: Some(t.inst_not_listed),
        },
        Lookup::NotListed | Lookup::NoMaster => SymbolLine::default(),
    }
}

/// Draws the line under the symbol field, when it warns of anything: the badges, the warning;
/// wrapped, never cut.
fn draw_symbol_line(ui: &mut Ui, line: &SymbolLine) {
    if line.badges.is_empty() && line.warning.is_none() {
        return;
    }
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        for text in &line.badges {
            ui.label(
                RichText::new(format!(" {text} "))
                    .small()
                    .color(Color32::WHITE)
                    .background_color(theme::WARN_BG),
            );
        }
        if let Some(w) = line.warning {
            ui.label(RichText::new(w).small().color(theme::WARN));
        }
    });
}

/// Draws the symbol field with its suggestions; returns the code picked from them.
fn symbol_field(ui: &mut Ui, t: &Texts, lang: Lang, f: &mut OrderForm, book: &InstrumentBook) -> Option<String> {
    let id = ui.make_persistent_id("order_symbol");
    let focused = ui.memory(|m| m.has_focus(id));
    let listed = if f.suggesting {
        suggestions(book, &f.symbol).len()
    } else {
        0
    };
    // Up and Down move the highlight instead of the cursor while the list is open.
    if focused && listed > 0 {
        ui.input_mut(|i| {
            if i.consume_key(Modifiers::NONE, Key::ArrowDown) {
                f.highlight = (f.highlight + 1).min(listed - 1);
            }
            if i.consume_key(Modifiers::NONE, Key::ArrowUp) {
                f.highlight = f.highlight.saturating_sub(1);
            }
        });
    }
    let mut edit = ui.add(
        TextEdit::singleline(&mut f.symbol)
            .id(id)
            .char_limit(16)
            .hint_text("EURUSD / 600519")
            .desired_width(f32::INFINITY),
    );
    if book.set().is_some() {
        edit = edit.on_hover_text(t.inst_search_hint);
    }
    if edit.changed() {
        f.suggesting = true;
        f.highlight = 0;
    }
    let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
    let list = if f.suggesting {
        suggestions(book, &f.symbol)
    } else {
        Vec::new()
    };
    let open = !list.is_empty() && (edit.has_focus() || f.list_hovered || enter);
    if !open {
        if !edit.has_focus() {
            f.close_suggestions();
        }
        return None;
    }
    let highlight = f.highlight.min(list.len() - 1);
    if enter {
        return list.get(highlight).map(|r| r.symbol.clone());
    }
    let mut picked = None;
    let shown = Frame::group(ui.style()).show(ui, |ui| {
        ScrollArea::vertical()
            .id_salt("order_symbol_list")
            .max_height(SUGGESTIONS_HEIGHT)
            .show(ui, |ui| {
                for (i, item) in list.iter().enumerate() {
                    if ui
                        .selectable_label(i == highlight, suggestion_text(lang, item))
                        .clicked()
                    {
                        picked = Some(item.symbol.clone());
                    }
                }
            });
    });
    f.list_hovered = shown.response.contains_pointer();
    picked
}

/// Why the quantity shortcuts are off, in words.
pub(crate) fn base_off_text(t: &Texts, off: BaseOff) -> &'static str {
    match off {
        BaseOff::NoPlan => t.qty_pct_no_plan,
        BaseOff::NoPrice => t.qty_pct_no_price,
    }
}

/// Draws the quantity shortcuts over the base `base` (lots, or why there is none); returns the
/// lots of the one clicked.
fn qty_shortcuts(ui: &mut Ui, t: &Texts, base: Result<u64, BaseOff>) -> Option<u64> {
    let mut picked = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        for pct in QTY_SHORTCUTS {
            let button = ui.add_enabled(base.is_ok(), Button::new(format!("{pct}%")).small());
            if button.clicked() {
                picked = base.ok().map(|n| lots_at(n, pct));
            }
            match base {
                Ok(n) => button.on_hover_text(t.qty_pct_base.replace("{n}", &n.to_string())),
                Err(off) => button.on_disabled_hover_text(base_off_text(t, off)),
            };
        }
    });
    picked
}

/// Draws the new order form on the background of its side.
pub fn show(app: &mut TradingApp, ui: &mut Ui) {
    let fill = theme::order_bg(app.order_form.side, ui.visuals().dark_mode);
    Frame::new()
        .fill(fill)
        .inner_margin(Margin::same(8))
        .corner_radius(4.0)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            body(app, ui);
        });
}

/// The new order form's heading, fields, button and feedback.
fn body(app: &mut TradingApp, ui: &mut Ui) {
    let t = app.t();
    let lang = app.lang;
    ui.heading(t.order_heading);
    let now = now_us();
    // The base of the quantity shortcuts: today's plan of the symbol.
    let qty_base = market_symbol(&app.order_form.symbol).map(|code| app.qty_base(&code, now));
    let today = kunlun_client::shanghai_day_number(i64::try_from(now).unwrap_or(i64::MAX));
    let book = &app.instruments;
    let f = &mut app.order_form;
    f.follow_unit();
    let mut detected = symbol_hint(&f.symbol);
    Grid::new("new_order")
        .num_columns(2)
        .spacing([8.0, 6.0])
        .show(ui, |ui| {
            ui.label(t.order_symbol);
            ui.vertical(|ui| {
                if let Some(code) = symbol_field(ui, t, lang, f, book) {
                    f.set_symbol(code);
                }
                detected = symbol_hint(&f.symbol);
                f.follow_unit();
                // A name being searched is no symbol: its charset is not an error.
                if !(book.set().is_some() && name_query(&f.symbol)) {
                    field_check(ui, t, &f.symbol, &check_symbol(&f.symbol));
                }
                draw_symbol_line(ui, &symbol_line(t, lang, book, &f.symbol));
            });
            ui.end_row();

            ui.label(t.order_side).on_hover_text(t.order_side_keys);
            ui.horizontal(|ui| {
                let dark = ui.visuals().dark_mode;
                for s in [Side::Buy, Side::Sell] {
                    ui.radio_value(
                        &mut f.side,
                        s,
                        RichText::new(s.describe(lang))
                            .strong()
                            .color(theme::side_bright(s, dark)),
                    );
                }
                ui.label(RichText::new("L / S").small().color(theme::HINT))
                    .on_hover_text(t.order_side_keys);
            });
            ui.end_row();

            let market = detected.market();
            ui.label(t.order_price);
            ui.vertical(|ui| {
                if ui
                    .add(
                        TextEdit::singleline(&mut f.price)
                            .hint_text("1.08345")
                            .desired_width(f32::INFINITY),
                    )
                    .lost_focus()
                {
                    f.tidy_price();
                }
                // A valid price shows nothing under it; only errors do.
                let parsed = f.price_value().unwrap_or_else(|| parse_price(&f.price));
                field_check(ui, t, &f.price, &parsed);
                if market == Some(Market::CnA) && parsed.as_ref().is_ok_and(|p| !on_cna_tick(p)) {
                    error(ui, t.order_price_tick);
                }
                if market == Some(Market::Fx) {
                    hint(ui, t.order_hint_fx_price);
                }
                // A limit price outside today's price limits warns, without blocking the order.
                let hints = market_symbol(&f.symbol)
                    .and_then(|code| price_hints(book, &code, parsed.as_ref().ok().copied(), today));
                if hints.is_some_and(|h| h.outside) {
                    error(ui, t.inst_outside);
                }
            });
            ui.end_row();

            let cna = market == Some(Market::CnA);
            ui.label(t.order_qty);
            ui.vertical(|ui| {
                ui.add(
                    TextEdit::singleline(&mut f.qty)
                        .hint_text(if cna { "10" } else { "100000" })
                        .desired_width(f32::INFINITY),
                );
                if let Some(lots) = qty_base.filter(|_| cna).and_then(|base| qty_shortcuts(ui, t, base)) {
                    f.qty = lots.to_string();
                }
                field_check(ui, t, &f.qty, &f.qty_value());
                if market == Some(Market::Fx) {
                    hint(ui, t.order_hint_fx_qty);
                }
            });
            ui.end_row();
        });

    let request = app.order_form.build();
    ui.add_space(4.0);
    if ui
        .add_enabled(
            request.is_ok(),
            egui::Button::new(RichText::new(t.order_submit).strong()),
        )
        .clicked()
    {
        if let Ok(req) = request {
            app.send_order(req);
        }
    }
    feedback(ui, t, lang, &app.order_feedback);
}

#[cfg(test)]
mod tests {
    use kunlun_client::{DayStatus, Price};

    use super::*;
    use crate::i18n::{EN, ZH_CN};
    use crate::model::instruments::tests::{book, item, items, DAY};

    #[test]
    fn suggestions_read_name_code_and_board() {
        let b = book(DAY, 1, (DAY, DayStatus::Ready), items());
        let texts = |q: &str| {
            suggestions(&b, q)
                .into_iter()
                .map(|r| suggestion_text(Lang::ZhCn, r))
                .collect::<Vec<_>>()
        };
        assert_eq!(texts("6005"), ["贵州茅台 (600519) · 上证主板"]);
        assert_eq!(
            texts("银行"),
            ["平安银行 (000001) · 上证主板", "浦发银行 (600000) · 上证主板"]
        );
        assert!(
            texts("600519").is_empty(),
            "the code of the only match is already typed"
        );
        assert_eq!(
            texts("60000"),
            ["浦发银行 (600000) · 上证主板", "*ST美丽 (600001) · 上证主板"]
        );
        let mut star = item("688981", "中芯国际");
        star.board = Board::Star.as_u8();
        assert_eq!(suggestion_text(Lang::ZhCn, &star), "中芯国际 (688981) · 科创板");
        assert_eq!(
            suggestion_text(Lang::En, &star),
            format!("中芯国际 (688981) · {}", Board::Star.describe(Lang::En))
        );
        assert!(
            suggestions(&InstrumentBook::default(), "600").is_empty(),
            "no master, no search"
        );
    }

    #[test]
    fn the_line_under_the_symbol_warns_only() {
        let z = &ZH_CN;
        let mut st = item("600001", "*ST美丽");
        st.flags = Flags::RISK_WARNING.with(Flags::DELISTING_RISK);
        let mut halted = item("000001", "平安银行");
        (halted.board, halted.status) = (Board::SzseMain.as_u8(), InstrumentStatus::Suspended.as_u8());
        let mut new = item("688827", "C钶锐");
        (new.board, new.flags) = (Board::Star.as_u8(), Flags::NEW_LISTING.with(Flags::NO_LIMIT));
        let mut bse = item("920002", "某北交所股");
        bse.board = Board::Bse.as_u8();
        let b = book(
            DAY,
            1,
            (DAY, DayStatus::Ready),
            vec![item("600519", "贵州茅台"), st, halted, new, bse],
        );
        // A listed symbol without anything to warn of: nothing, no name, board or market.
        assert_eq!(symbol_line(z, Lang::ZhCn, &b, "600519"), SymbolLine::default());
        let badges = |code: &str| symbol_line(z, Lang::ZhCn, &b, code).badges;
        assert_eq!(badges("600001"), ["*ST"], "*ST alone");
        assert_eq!(badges("000001"), ["停牌"]);
        assert!(badges("688827").is_empty(), "新股 is no warning");
        assert_eq!(badges("920002"), ["暂不支持交易"]);
        // Every badge is still known, for the cases that warn.
        assert_eq!(badges_of(z, &b, "688827"), [("新股", false)]);
        // Not listed, a name nothing matches: the warning.
        assert_eq!(
            symbol_line(z, Lang::ZhCn, &b, "601111").warning,
            Some("商品档中没有此代码")
        );
        assert_eq!(symbol_line(z, Lang::ZhCn, &b, "茅台"), SymbolLine::default());
        assert_eq!(
            symbol_line(z, Lang::ZhCn, &b, "不存在").warning,
            Some("商品档中没有符合的名称")
        );
        // Without a master, or for an FX pair or a code in part, nothing.
        assert_eq!(
            symbol_line(z, Lang::ZhCn, &InstrumentBook::default(), "601111"),
            SymbolLine::default()
        );
        for typed in ["EURUSD", "6005"] {
            assert_eq!(symbol_line(&EN, Lang::En, &b, typed), SymbolLine::default());
        }
    }

    /// Every badge of the listed `code` with whether it warns.
    fn badges_of(t: &Texts, b: &InstrumentBook, code: &str) -> Vec<(&'static str, bool)> {
        let Lookup::Found(item) = b.lookup(code) else {
            panic!("{code} is listed")
        };
        badges(t, Lang::ZhCn, item)
            .into_iter()
            .map(|x| (x.text, x.warns))
            .collect()
    }

    #[test]
    fn a_price_outside_the_limits_still_warns() {
        let b = book(DAY, 1, (DAY, DayStatus::Ready), items());
        let outside =
            |p: i64, today: u32| price_hints(&b, "600519", Price::new(p, 2), today).is_some_and(|h| h.outside);
        assert!(!outside(171_000, DAY));
        assert!(outside(190_000, DAY));
        assert!(
            !outside(190_000, DAY + 1),
            "yesterday's master on a trading day: no warning"
        );
        assert_eq!(ZH_CN.inst_outside, "超出涨跌停，交易所将拒单");
    }
}
