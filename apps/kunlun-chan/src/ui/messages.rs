//! The messages tab of the trading column: the message feed, each line with its time and who says
//! it, wrapped to the width of the tab, and a row of checkboxes above it that hide the speakers not
//! wanted. Instrument codes in the lines are shown as the names the instrument master gives them
//! (the feed itself keeps the codes). The tab's title counts the messages that came while another
//! tab was in view.

use egui::text::{LayoutJob, TextFormat};
use egui::{Key, RichText, ScrollArea, Ui};
use kunlun_trading_app::model::host_tab::HostTab;
use kunlun_trading_app::model::timefmt::time_of_day;
use kunlun_trading_app::theme;

use crate::app::ChanApp;
use crate::chan::messages::Speaker;
use crate::i18n::{named, ZH};
use crate::ui::{colors, markdown};

/// The tab's title: `消息`, or `消息 (3)` with `unread` messages while another tab is in view.
pub fn tab(unread: usize, selected: bool) -> HostTab {
    let title = if unread > 0 && !selected {
        format!("{} ({unread})", ZH.tab_messages)
    } else {
        ZH.tab_messages.to_string()
    };
    HostTab {
        title,
        alert: unread > 0,
    }
}

/// Messages the filter shows that are newer than `seen_us`.
pub fn unread(app: &ChanApp, seen_us: u64) -> usize {
    app.chan.messages.visible().filter(|m| m.ts_us > seen_us).count()
}

/// Gives the trading App the tab's title before it draws its bar.
pub fn sync_tab(app: &mut ChanApp) {
    let selected = app.trading.host_tab_selected();
    let unread = if selected { 0 } else { unread(app, app.messages_seen_us) };
    app.trading.host_tab = Some(tab(unread, selected));
}

/// Draws the tab's content and marks every message as seen.
pub fn show(app: &mut ChanApp, ui: &mut Ui) {
    if let Some(newest) = app.chan.messages.visible().map(|m| m.ts_us).max() {
        app.messages_seen_us = app.messages_seen_us.max(newest);
    }
    ui.horizontal_wrapped(|ui| {
        for speaker in Speaker::ALL {
            let mut shown = app.chan.messages.filter.shows(speaker);
            let label = RichText::new(named(speaker.label())).color(colors::speaker(speaker));
            if ui.checkbox(&mut shown, label).changed() {
                app.chan.messages.filter.set(speaker, shown);
            }
        }
    });
    let tz = app.trading.cfg.tz.clone();
    let book = &app.trading.instruments;
    let lines: Vec<(String, Speaker, String)> = app
        .chan
        .messages
        .visible()
        .map(|m| {
            let text = with_names(&named(&m.text), |code| book.name(code).map(str::to_string));
            (time_of_day(m.ts_us, &tz), m.speaker, text)
        })
        .collect();
    // PageUp and PageDown move the feed unless a text field has the keyboard.
    let page = ui.available_height();
    let typing = ui.ctx().wants_keyboard_input();
    let delta = ui.ctx().input(|i| {
        if typing {
            0.0
        } else if i.key_pressed(Key::PageUp) {
            page
        } else if i.key_pressed(Key::PageDown) {
            -page
        } else {
            0.0
        }
    });
    // Every line is wrapped to the width of the tab; only the lines in view are painted.
    let width = (ui.available_width() - ui.spacing().scroll.bar_width - 4.0).max(40.0);
    let gap = ui.spacing().item_spacing.y;
    let body = egui::TextStyle::Body.resolve(ui.style());
    let mono = egui::TextStyle::Monospace.resolve(ui.style());
    let text_colour = ui.visuals().text_color();
    let look = markdown::Look::of(ui);
    let galleys: Vec<std::sync::Arc<egui::Galley>> = lines
        .iter()
        .map(|(time, speaker, text)| {
            let mut job = LayoutJob::default();
            job.wrap.max_width = width;
            job.append(time.get(..5).unwrap_or(time), 0.0, format(mono.clone(), theme::HINT));
            job.append(
                &named(speaker.label()),
                6.0,
                format(body.clone(), colors::speaker(*speaker)),
            );
            // Her words keep their bold, italic, struck-out and code marks; a line has no room for
            // the rest of Markdown.
            if *speaker == Speaker::Chan {
                look.append(&mut job, &markdown::spans(text), text_colour, 6.0);
            } else {
                job.append(text, 6.0, format(body.clone(), text_colour));
            }
            ui.painter().layout_job(job)
        })
        .collect();
    ScrollArea::vertical()
        .auto_shrink([false, false])
        .stick_to_bottom(true)
        .show_viewport(ui, |ui, viewport| {
            if delta != 0.0 {
                ui.scroll_with_delta(egui::vec2(0.0, delta));
            }
            let total: f32 = galleys.iter().map(|g| g.size().y + gap).sum();
            let (rect, _) = ui.allocate_exact_size(egui::vec2(width, total), egui::Sense::hover());
            let painter = ui.painter_at(ui.clip_rect());
            let mut y = 0.0;
            for galley in &galleys {
                let h = galley.size().y;
                if y + h >= viewport.min.y && y <= viewport.max.y {
                    painter.galley(rect.min + egui::vec2(0.0, y), galley.clone(), text_colour);
                }
                y += h + gap;
            }
        });
}

/// The format of a part of a line.
fn format(font_id: egui::FontId, color: egui::Color32) -> TextFormat {
    TextFormat {
        font_id,
        color,
        ..Default::default()
    }
}

/// `text` with each six-digit code the instrument master knows written as its name. A code is a run
/// of exactly six digits that no letter, digit, point or comma touches, and that is not a number of
/// shares (followed by `股`).
pub fn with_names(text: &str, name_of: impl Fn(&str) -> Option<String>) -> String {
    let chars: Vec<char> = text.chars().collect();
    let touches = |c: Option<&char>| c.is_some_and(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | ','));
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        if !chars[i].is_ascii_digit() {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        let start = i;
        while i < chars.len() && chars[i].is_ascii_digit() {
            i += 1;
        }
        let run: String = chars[start..i].iter().collect();
        let before = start.checked_sub(1).and_then(|b| chars.get(b));
        let shares = chars[i..].iter().find(|c| !c.is_whitespace()) == Some(&'股');
        let name = (run.len() == 6 && !touches(before) && !touches(chars.get(i)) && !shares)
            .then(|| name_of(&run))
            .flatten();
        out.push_str(name.as_deref().unwrap_or(&run));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tab_counts_what_came_while_another_tab_was_in_view() {
        assert_eq!(
            tab(0, false),
            HostTab {
                title: "消息".into(),
                alert: false
            }
        );
        assert_eq!(
            tab(3, false),
            HostTab {
                title: "消息 (3)".into(),
                alert: true
            }
        );
        assert_eq!(tab(3, true).title, "消息");
    }

    #[test]
    fn codes_are_written_as_names_but_not_numbers_of_shares_prices_or_parts_of_words() {
        let name = |code: &str| match code {
            "600036" => Some("招商银行".to_string()),
            "600519" => Some("贵州茅台".to_string()),
            "600000" => Some("浦发银行".to_string()),
            _ => None,
        };
        assert_eq!(
            with_names("昆仑酱想买入 600036，被拦下：该商品当日有目标或任务", name),
            "昆仑酱想买入 招商银行，被拦下：该商品当日有目标或任务"
        );
        assert_eq!(
            with_names("成交 600519 买入 100 股 @1,523.10（你）", name),
            "成交 贵州茅台 买入 100 股 @1,523.10（你）"
        );
        assert_eq!(
            with_names("买入 600000 股", name),
            "买入 600000 股",
            "a number of shares"
        );
        assert_eq!(with_names("单号 Nchan0600519", name), "单号 Nchan0600519");
        assert_eq!(with_names("总计 1600519 元，6005190", name), "总计 1600519 元，6005190");
        assert_eq!(with_names("价 600519.50", name), "价 600519.50");
        assert_eq!(
            with_names("300750 未知", name),
            "300750 未知",
            "a code without a name stays"
        );
        assert_eq!(with_names("(600519)", name), "(贵州茅台)");
    }
}
