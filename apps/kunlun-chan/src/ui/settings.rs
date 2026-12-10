//! The settings window: the folder the working folders of the accounts are kept in, and how many
//! symbols are looked at with how old their bars are.

use egui::{RichText, Ui};
use kunlun_trading_app::model::timefmt::now_us;
use kunlun_trading_app::theme;

use crate::app::ChanApp;
use crate::brain::Effort;
use crate::chan::explain::player::Speed;
use crate::chan::schedule::DAY_CAP;
use crate::i18n::{NAME_MAX_CHARS, ZH};
use crate::ui::ai_settings::{self, AiForm};

/// The tabs of the window.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SettingsTab {
    /// The folder the working folders are kept in
    #[default]
    Folder,
    /// The AI the character thinks with
    Ai,
    /// The name, whether the figure is shown, what the pause does and the rounds
    Chan,
}

/// What the window holds between frames.
#[derive(Default)]
pub struct SettingsUi {
    /// The window is open
    pub open: bool,
    /// The tab in view
    pub tab: SettingsTab,
    /// The AI tab's fields
    pub ai: AiForm,
    /// The folder as typed
    input: String,
    /// The name as typed; read from the settings when the tab is first drawn
    name_input: Option<String>,
    /// How the last application went
    outcome: Option<Result<(), String>>,
}

impl SettingsUi {
    /// Opens the window with the folder now set in its field.
    pub fn open_with(&mut self, root: Option<&std::path::Path>) {
        self.open = true;
        self.input = root.map(|p| p.display().to_string()).unwrap_or_default();
        self.name_input = None;
        self.outcome = None;
    }
}

/// The line that says how many symbols are looked at and how old the oldest bars are.
pub fn feed_line(symbols: usize, staleness_us: Option<u64>) -> String {
    let age = staleness_us.map_or_else(
        || ZH.settings_feed_none.to_string(),
        |us| format!("{} {}", us / 60_000_000, ZH.settings_feed_minutes),
    );
    format!(
        "{} {} {}，{} {age}",
        ZH.settings_feed_prefix, symbols, ZH.settings_feed_symbols, ZH.settings_feed_oldest
    )
}

/// Draws the window while it is open.
pub fn window(app: &mut ChanApp, ctx: &egui::Context) {
    if !app.settings.open {
        return;
    }
    let mut open = true;
    egui::Window::new(ZH.menu_settings)
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .default_width(560.0)
        .show(ctx, |ui| body(app, ui));
    if !open {
        app.settings.open = false;
    }
}

fn body(app: &mut ChanApp, ui: &mut Ui) {
    ui.horizontal(|ui| {
        for (tab, label) in [
            (SettingsTab::Folder, ZH.settings_tab_folder),
            (SettingsTab::Ai, ZH.settings_tab_ai),
            (SettingsTab::Chan, ZH.settings_tab_chan),
        ] {
            if ui.selectable_value(&mut app.settings.tab, tab, label).clicked() && tab == SettingsTab::Ai {
                app.settings.ai.reset();
            }
        }
    });
    ui.separator();
    match app.settings.tab {
        SettingsTab::Folder => folder_body(app, ui),
        SettingsTab::Ai => ai_settings::show(app, ui),
        SettingsTab::Chan => chan_body(app, ui),
    }
}

/// How many rounds of the day's cap were started.
fn turns_text(today: u32, cap: u32) -> String {
    format!("{} {today}/{cap}", ZH.turns_label)
}

/// A row of radio buttons after `label`, one for each of `options`; whether the choice changed.
fn choice<T: PartialEq + Copy>(ui: &mut Ui, label: &str, value: &mut T, options: &[(T, &str)]) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label(label);
        for (option, text) in options {
            changed |= ui.radio_value(value, *option, *text).changed();
        }
    });
    changed
}

fn chan_body(app: &mut ChanApp, ui: &mut Ui) {
    let mut renamed: Option<String> = None;
    let current = app.chan.config.name.clone();
    let typed = app.settings.name_input.get_or_insert(current);
    ui.horizontal(|ui| {
        ui.label(ZH.chan_name);
        let field = ui.add(
            egui::TextEdit::singleline(typed)
                .char_limit(NAME_MAX_CHARS)
                .desired_width(160.0),
        );
        if field.lost_focus() {
            renamed = Some(typed.clone());
        }
    });
    ui.label(RichText::new(ZH.chan_name_hint).color(theme::HINT));
    if let Some(name) = renamed {
        let result = app.rename(&name);
        app.settings.name_input = Some(app.chan.config.name.clone());
        app.settings.outcome = Some(result.map_err(|e| e.to_string()));
    }
    ui.separator();
    let mut changed = false;
    changed |= ui
        .checkbox(&mut app.chan.config.hide_character, ZH.chan_hide_character)
        .changed();
    ui.label(RichText::new(ZH.chan_hide_character_hint).color(theme::HINT));
    ui.separator();
    ui.label(RichText::new(ZH.chan_explain).strong());
    let explain = &mut app.chan.config.explain;
    changed |= choice(
        ui,
        ZH.chan_explain_speed,
        &mut explain.speed,
        &[
            (Speed::Slow, ZH.chan_explain_speed_slow),
            (Speed::Normal, ZH.chan_explain_speed_normal),
            (Speed::Fast, ZH.chan_explain_speed_fast),
        ],
    );
    changed |= choice(
        ui,
        ZH.chan_explain_effort,
        &mut explain.effort,
        &[
            (Effort::High, ZH.chan_explain_effort_high),
            (Effort::Low, ZH.chan_explain_effort_low),
        ],
    );
    ui.label(RichText::new(ZH.chan_explain_effort_hint).color(theme::HINT));
    ui.separator();
    changed |= ui
        .checkbox(&mut app.chan.config.pause.cancel_orders, ZH.chan_cancel_orders)
        .changed();
    changed |= ui.checkbox(&mut app.chan.config.marquee, ZH.chan_marquee).changed();
    if cfg!(feature = "sound") {
        changed |= ui.checkbox(&mut app.chan.config.sound, ZH.chan_sound).changed();
    } else {
        ui.label(RichText::new(ZH.chan_sound_off_build).color(theme::HINT));
    }
    ui.separator();
    ui.label(format!("{}：{}", ZH.chan_max_watch, ZH.chan_max_watch_text));
    let cap = app.chan.config.turn_cap.unwrap_or(DAY_CAP);
    ui.label(format!(
        "{}：{}",
        ZH.chan_turns_today,
        turns_text(app.chan.turns.turns_today(), cap)
    ));
    if let Some(ws) = &app.chan.workspace {
        ui.label(format!("{}: {}", ZH.settings_current, ws.dir().display()));
    }
    if changed {
        app.settings.outcome = Some(app.chan.config.save(app.chan.exe_dir()).map_err(|e| e.to_string()));
    }
    match &app.settings.outcome {
        Some(Ok(())) => {
            ui.label(RichText::new(ZH.chan_saved).color(theme::OK));
        }
        Some(Err(e)) => {
            ui.label(RichText::new(format!("{}: {e}", ZH.settings_save_failed)).color(theme::WARN));
        }
        None => {}
    }
}

fn folder_body(app: &mut ChanApp, ui: &mut Ui) {
    if let Some(ws) = &app.chan.workspace {
        ui.label(format!("{}: {}", ZH.settings_current, ws.dir().display()));
    }
    ui.label(ZH.settings_root);
    ui.add(
        egui::TextEdit::singleline(&mut app.settings.input)
            .hint_text(ZH.settings_root_hint)
            .desired_width(420.0),
    );
    ui.label(RichText::new(ZH.settings_sync_warning).color(theme::HINT));
    ui.horizontal(|ui| {
        if ui.button(ZH.settings_apply).clicked() {
            let text = app.settings.input.clone();
            app.settings.outcome = Some(app.chan.set_workspace_root(&text));
        }
        if ui.button(ZH.settings_close).clicked() {
            app.settings.open = false;
        }
    });
    match &app.settings.outcome {
        Some(Ok(())) => {
            ui.label(RichText::new(ZH.settings_applied).color(theme::OK));
        }
        Some(Err(e)) => {
            ui.label(RichText::new(format!("{}: {e}", ZH.settings_save_failed)).color(theme::WARN));
        }
        None => {}
    }
    ui.separator();
    let staleness = app.chan.feed.staleness(now_us());
    ui.label(feed_line(app.chan.feed.len(), staleness));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_turn_count_reads_today_over_the_cap() {
        assert_eq!(turns_text(12, 60), "回合 12/60");
    }

    #[test]
    fn the_feed_line_names_the_symbols_and_the_age_of_the_oldest_bars() {
        assert_eq!(feed_line(12, Some(3 * 60_000_000 + 5)), "关注 12 档，最旧数据 3 分钟前");
        assert_eq!(feed_line(0, None), "关注 0 档，最旧数据 尚无数据");
    }
}
