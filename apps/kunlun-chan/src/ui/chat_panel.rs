//! The chat: the conversation with the character, the state of the link to her AI, and the line the
//! player writes. It sits under the chart.

use egui::{Color32, Id, Key, Modifiers, RichText, ScrollArea, Ui};
use kunlun_trading_app::model::timefmt::now_us;
use kunlun_trading_app::theme;

use crate::app::ChanApp;
use crate::brain::{BrainCommand, BrainStatus, ChatLine, Who};
use crate::chan::explain::prompt::Length;
use crate::chan::explain::Source;
use crate::chan::messages::Speaker;
use crate::explain_stage::{self, Activity};
use crate::i18n::{fill, named, ZH};
use crate::ui::explain_bubble::word_button;
use crate::ui::settings::SettingsTab;
use crate::ui::{colors, markdown};

/// Height of the chat at start, when the window leaves the chart room for it.
pub const HEIGHT: f32 = 282.0;
/// Rows of the writing field.
pub const INPUT_ROWS: usize = 2;

/// The colour of the light and the words of a status, which the chat puts after her name:
/// `昆仑酱：正在查资料…`.
pub fn status_light(status: &BrainStatus, busy: bool) -> (Color32, String) {
    match status {
        BrainStatus::Ready { .. } if busy => (theme::PENDING, ZH.chat_working.to_string()),
        BrainStatus::Ready { .. } => (theme::OK, ZH.ai_connected.to_string()),
        BrainStatus::Connecting => (theme::PENDING, ZH.ai_connecting.to_string()),
        BrainStatus::AuthRequired(_) => (theme::PENDING, ZH.ai_auth.to_string()),
        BrainStatus::Failed { hint, .. } => (theme::WARN, format!("{}：{hint}", ZH.ai_failed)),
        BrainStatus::Disconnected => (theme::HINT, ZH.ai_disconnected.to_string()),
    }
}

/// What a line shows: the speaker and the text, where a failed turn reads as a grey line.
pub fn line_text(line: &ChatLine) -> String {
    if line.failed {
        format!("{}（{}）", named(ZH.chat_no_reply), line.text)
    } else if line.cancelled {
        format!("{} {}", line.text, ZH.chat_cancelled).trim().to_string()
    } else {
        line.text.clone()
    }
}

/// What the buttons under a reply of hers show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Buttons {
    /// She has not explained it
    Start,
    /// She is making the script, for this many seconds
    Waiting(u64),
    /// She is explaining it
    Playing,
    /// She explained it
    Explained {
        /// What she explained is the script her AI wrote, so it can be played again; a script made
        /// of her own words is not worth playing again, and the button asks the AI once more
        replay: bool,
        /// How many drawings of it are on the chart
        on_chart: usize,
        /// Whether some of its drawings are put away
        hidden: bool,
    },
}

/// What the buttons under the reply `reply_us` show.
pub fn buttons_of(app: &ChanApp, reply_us: u64) -> Buttons {
    match app.explain.activity(reply_us) {
        Some(Activity::Waiting(seconds)) => Buttons::Waiting(seconds),
        Some(Activity::Playing) => Buttons::Playing,
        None => match app.chan.explains.get(reply_us) {
            None => Buttons::Start,
            Some(scene) => Buttons::Explained {
                replay: scene.source == Source::Ai,
                on_chart: app.chan.drawings.group_len(reply_us),
                hidden: !scene.kept.is_empty(),
            },
        },
    }
}

/// What a click on the buttons under a reply asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ask {
    Start(u64),
    /// Ask the AI again, for a script of this length
    Again(u64, Length),
    Stop,
    Clear(u64),
    Show(u64),
}

/// The buttons under the reply `reply_us`; what was clicked comes back.
fn explain_row(ui: &mut Ui, shown: Buttons, reply_us: u64) -> Option<Ask> {
    let mut ask = None;
    ui.push_id(("kc_explain", reply_us), |ui| {
        ui.horizontal(|ui| {
            ui.add_space(2.0);
            match shown {
                Buttons::Start => {
                    if word_button(ui, ZH.explain_start, true)
                        .on_hover_text(ZH.explain_start_hint)
                        .clicked()
                    {
                        ask = Some(Ask::Start(reply_us));
                    }
                }
                Buttons::Waiting(seconds) => {
                    if word_button(ui, ZH.explain_stop, true).clicked() {
                        ask = Some(Ask::Stop);
                    }
                    ui.label(
                        RichText::new(fill(ZH.explain_waiting, &[&seconds.to_string()]))
                            .small()
                            .color(theme::HINT),
                    );
                }
                Buttons::Playing => {
                    if word_button(ui, ZH.explain_stop, true).clicked() {
                        ask = Some(Ask::Stop);
                    }
                }
                Buttons::Explained {
                    replay,
                    on_chart,
                    hidden,
                } => {
                    let (word, hint) = if replay {
                        (ZH.explain_replay, ZH.explain_replay_hint)
                    } else {
                        (ZH.explain_start, ZH.explain_start_hint)
                    };
                    let button = word_button(ui, word, true).on_hover_text(hint);
                    if button.clicked() {
                        ask = Some(Ask::Start(reply_us));
                    }
                    if replay {
                        button.context_menu(|ui| {
                            for (text, length) in [
                                (ZH.explain_again, Length::Normal),
                                (ZH.explain_shorter, Length::Short),
                                (ZH.explain_longer, Length::Long),
                            ] {
                                if ui.button(text).clicked() {
                                    ask = Some(Ask::Again(reply_us, length));
                                    ui.close();
                                }
                            }
                        });
                    }
                    if on_chart > 0 {
                        let label = format!("{} {on_chart}", ZH.explain_clear);
                        if word_button(ui, &label, true)
                            .on_hover_text(ZH.explain_clear_hint)
                            .clicked()
                        {
                            ask = Some(Ask::Clear(reply_us));
                        }
                    } else if hidden
                        && word_button(ui, ZH.explain_show, true)
                            .on_hover_text(ZH.explain_show_hint)
                            .clicked()
                    {
                        ask = Some(Ask::Show(reply_us));
                    }
                }
            }
        });
    });
    ask
}

/// Whether Shift+Enter was pressed in the writing field `id`: the key that sends. It is taken before
/// the field sees it, so the field only gets a plain Enter, which starts a new line.
fn take_send_key(ui: &Ui, id: Id) -> bool {
    ui.memory(|m| m.has_focus(id)) && ui.input_mut(|i| i.consume_key(Modifiers::SHIFT, Key::Enter))
}

/// Draws the chat.
pub fn show(app: &mut ChanApp, ui: &mut Ui) {
    // The panel keeps the height its content filled; the content fills all of it, so the height
    // the panel was given (or dragged to) stays from frame to frame.
    ui.set_min_height(ui.available_height());
    let busy = app.brain.running.is_some();
    let disconnected = matches!(app.brain.status, BrainStatus::Disconnected);
    // Until the account's working folder is open its settings are not read: the link is on its way.
    let opening = app.bound.is_none() && disconnected;
    let not_set = !opening && !app.ai.cfg.configured && disconnected;
    ui.horizontal(|ui| {
        ui.strong(ZH.chat_title);
        let shown = if opening {
            BrainStatus::Connecting
        } else {
            app.brain.status.clone()
        };
        let (color, text) = status_light(&shown, busy);
        let light = ui.label(RichText::new("●").color(color));
        let words = ui.label(format!("{}：{text}", named(ZH.chat_chan)));
        if let BrainStatus::Ready { agent_name, .. } = &shown {
            light.on_hover_text(agent_name);
            words.on_hover_text(agent_name);
        }
        if let BrainStatus::AuthRequired(methods) = app.brain.status.clone() {
            for m in methods {
                if !crate::ui::ai_settings::allowed_login(&app.ai.cfg.default, &m) {
                    continue;
                }
                if m.terminal {
                    ui.label(RichText::new(ZH.ai_login_terminal).color(theme::HINT));
                } else if ui.button(format!("{} {}", ZH.ai_login, m.name)).clicked() {
                    app.brain.send(BrainCommand::Authenticate(m.id.clone()));
                }
            }
        }
        if busy && ui.button(ZH.chat_cancel).clicked() {
            app.brain.cancel();
        }
    });
    if not_set {
        ui.label(RichText::new(ZH.chat_not_set).color(theme::HINT));
        if ui.button(ZH.chat_open_settings).clicked() {
            let root = app.chan.config.workspace_root.clone();
            app.settings.open_with(root.as_deref());
            app.settings.tab = SettingsTab::Ai;
        }
        return;
    }
    let input_height = ui.text_style_height(&egui::TextStyle::Body) * INPUT_ROWS as f32 + 16.0;
    let list_height = (ui.available_height() - input_height - 8.0).max(40.0);
    let mut asked = None;
    ScrollArea::vertical()
        .id_salt("kc_chat_lines")
        .max_height(list_height)
        .auto_shrink([false, false])
        .stick_to_bottom(true)
        .show(ui, |ui| {
            for line in &app.brain.lines {
                let (name, color) = match line.who {
                    Who::Player => (
                        std::borrow::Cow::Borrowed(ZH.chat_player),
                        colors::speaker(Speaker::Player),
                    ),
                    Who::Chan => (named(ZH.chat_chan), colors::speaker(Speaker::Chan)),
                };
                let body = line_text(line);
                // Her words are Markdown; the player's are shown as typed.
                if line.who == Who::Chan && !line.failed && !body.is_empty() {
                    let id = Id::new("kc_chat_md").with(line.id);
                    markdown::show(ui, &markdown::blocks(&body), Some((name.as_ref(), color)), id);
                    if line.explainable() {
                        if let Some(ask) = explain_row(ui, buttons_of(app, line.ts), line.ts) {
                            asked = Some(ask);
                        }
                    }
                    continue;
                }
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(name).color(color).strong());
                    if line.failed {
                        ui.label(RichText::new(body).color(theme::HINT));
                    } else if line.streaming && body.is_empty() {
                        ui.label(RichText::new(ZH.chat_typing).color(theme::HINT));
                    } else {
                        ui.label(body);
                    }
                });
            }
        });
    match asked {
        Some(Ask::Start(reply_us)) => explain_stage::start(app, reply_us),
        Some(Ask::Again(reply_us, length)) => explain_stage::start_again(app, reply_us, length),
        Some(Ask::Stop) => explain_stage::stop(app),
        Some(Ask::Clear(reply_us)) => {
            explain_stage::put_away(app, reply_us);
        }
        Some(Ask::Show(reply_us)) => explain_stage::show_group(app, reply_us),
        None => {}
    }
    let id = Id::new("kc_chat_input");
    let enter = take_send_key(ui, id);
    let can = app.brain.can_chat();
    let mut send = false;
    ui.horizontal(|ui| {
        let width = (ui.available_width() - 64.0).max(80.0);
        ui.add(
            egui::TextEdit::multiline(&mut app.chat_input)
                .id(id)
                .desired_rows(INPUT_ROWS)
                .desired_width(width)
                .hint_text(named(ZH.chat_hint)),
        );
        if ui.add_enabled(can, egui::Button::new(ZH.chat_send)).clicked() {
            send = true;
        }
    });
    if (enter || send) && can && !app.chat_input.trim().is_empty() {
        let text = std::mem::take(&mut app.chat_input);
        let note = explain_stage::follow_up(app);
        if app.brain.chat_with_note(&text, note.as_deref(), now_us()) {
            explain_stage::pause_by(app, crate::chan::explain::player::PauseBy::Chat);
        }
        ui.memory_mut(|m| m.request_focus(id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brain::errors::ErrorClass;

    fn line(text: &str) -> ChatLine {
        ChatLine {
            id: 1,
            who: Who::Chan,
            text: text.into(),
            failed: false,
            cancelled: false,
            streaming: false,
            ts: 0,
        }
    }

    #[test]
    fn a_failed_turn_reads_as_no_reply_with_its_reason_and_a_cancelled_one_says_so() {
        let mut l = line("连接不稳，稍后再试");
        l.failed = true;
        assert_eq!(line_text(&l), "昆仑酱没有回应（连接不稳，稍后再试）");
        let mut c = line("好的，我先");
        c.cancelled = true;
        assert_eq!(line_text(&c), "好的，我先 （已取消）");
        assert_eq!(line_text(&line("你好")), "你好");
    }

    #[test]
    fn the_light_follows_the_state_of_the_link() {
        let ready = BrainStatus::Ready {
            agent_name: "Kimi".into(),
            version: None,
        };
        assert_eq!(status_light(&ready, false), (theme::OK, "已连接".to_string()));
        assert_eq!(status_light(&ready, true), (theme::PENDING, "正在查资料…".to_string()));
        assert_eq!(status_light(&BrainStatus::Connecting, false).0, theme::PENDING);
        assert_eq!(
            status_light(&BrainStatus::AuthRequired(vec![]), false).0,
            theme::PENDING
        );
        assert_eq!(status_light(&BrainStatus::Disconnected, false).0, theme::HINT);
        let failed = BrainStatus::Failed {
            class: ErrorClass::Config,
            hint: "需要 Node.js 22.19 以上".into(),
        };
        let (color, text) = status_light(&failed, false);
        assert_eq!(color, theme::WARN);
        assert!(text.contains("Node.js"));
    }

    /// The text of a focused writing field holding `hi`, and whether the chat sends, after Enter is
    /// pressed in it with `modifiers`.
    fn press_enter(modifiers: Modifiers) -> (String, bool) {
        let ctx = egui::Context::default();
        let id = Id::new("kc_chat_input_test");
        let mut text = String::from("hi");
        let mut sent = false;
        for frame in 0..2 {
            let events = if frame == 1 {
                vec![egui::Event::Key {
                    key: Key::Enter,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers,
                }]
            } else {
                Vec::new()
            };
            let _ = ctx.run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        if frame == 0 {
                            ui.memory_mut(|m| m.request_focus(id));
                        }
                        sent |= take_send_key(ui, id);
                        ui.add(egui::TextEdit::multiline(&mut text).id(id));
                    });
                },
            );
        }
        (text, sent)
    }

    #[test]
    fn enter_starts_a_new_line_and_shift_enter_sends() {
        assert_eq!(press_enter(Modifiers::NONE), ("hi\n".to_string(), false));
        assert_eq!(press_enter(Modifiers::SHIFT), ("hi".to_string(), true));
    }

    /// The texts drawn for the buttons under a reply in `shown`.
    fn row_words(shown: Buttons) -> Vec<String> {
        let ctx = egui::Context::default();
        let mut words = Vec::new();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let _ = explain_row(ui, shown, 7);
            });
        });
        let out = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let _ = explain_row(ui, shown, 7);
            });
        });
        fn walk(shape: &egui::Shape, words: &mut Vec<String>) {
            match shape {
                egui::Shape::Text(t) => words.push(t.galley.text().to_string()),
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, words)),
                _ => {}
            }
        }
        for clipped in &out.shapes {
            walk(&clipped.shape, &mut words);
        }
        words
    }

    #[test]
    fn the_buttons_under_a_reply_say_what_can_be_done_with_its_explanation() {
        assert_eq!(row_words(Buttons::Start), ["讲解"]);
        assert_eq!(row_words(Buttons::Playing), ["停止"]);
        assert_eq!(row_words(Buttons::Waiting(12)), ["停止", "她在想怎么讲 12 秒"]);
        assert_eq!(
            row_words(Buttons::Explained {
                replay: true,
                on_chart: 0,
                hidden: false
            }),
            ["重播"]
        );
        assert_eq!(
            row_words(Buttons::Explained {
                replay: true,
                on_chart: 7,
                hidden: false
            }),
            ["重播", "清除图形 7"]
        );
        assert_eq!(
            row_words(Buttons::Explained {
                replay: true,
                on_chart: 0,
                hidden: true
            }),
            ["重播", "显示图形"]
        );
        assert_eq!(
            row_words(Buttons::Explained {
                replay: true,
                on_chart: 2,
                hidden: true
            }),
            ["重播", "清除图形 2"],
            "some are on the chart: they are the ones to clear"
        );
        // A scene of her own words is not played again: the button asks her AI once more, and the
        // drawings can still be cleared and shown.
        assert_eq!(
            row_words(Buttons::Explained {
                replay: false,
                on_chart: 3,
                hidden: false
            }),
            ["讲解", "清除图形 3"]
        );
        assert_eq!(
            row_words(Buttons::Explained {
                replay: false,
                on_chart: 0,
                hidden: true
            }),
            ["讲解", "显示图形"]
        );
    }

    /// The height a bottom panel keeps after `frames` frames when its content is `short` points
    /// shorter than the room it is given, or fills it.
    fn panel_height_after(frames: usize, short: f32, fill: bool) -> f32 {
        let ctx = egui::Context::default();
        let mut height = 0.0;
        for _ in 0..frames {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 900.0))),
                    ..Default::default()
                },
                |ctx| {
                    let r = egui::TopBottomPanel::bottom("p")
                        .resizable(true)
                        .default_height(650.0)
                        .min_height(120.0)
                        .show(ctx, |ui| {
                            if fill {
                                ui.set_min_height(ui.available_height());
                            }
                            let h = (ui.available_height() - short).max(0.0);
                            ui.allocate_exact_size(egui::vec2(10.0, h), egui::Sense::hover());
                        });
                    height = r.response.rect.height();
                },
            );
        }
        height
    }

    #[test]
    fn a_panel_whose_content_falls_short_shrinks_each_frame_unless_the_content_fills_it() {
        assert!(
            panel_height_after(40, 8.0, false) < 400.0,
            "it shrinks toward the minimum"
        );
        assert!(
            (panel_height_after(40, 8.0, true) - 650.0).abs() < 1.0,
            "filled, it keeps 650"
        );
    }
}
