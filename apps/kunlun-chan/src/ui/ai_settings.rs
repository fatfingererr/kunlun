//! The AI tab of the settings: which agent or model the character thinks with, how it is logged in,
//! where the keys are, what was used and where to look at what was sent.

use std::collections::BTreeMap;
use std::path::PathBuf;

use egui::{RichText, Ui};
use kunlun_trading_app::theme;

use crate::app::ChanApp;
use crate::brain::acp::AuthMethodInfo;
use crate::brain::config::{AgentSpec, AiConfig, DirectSpec, Selected};
use crate::brain::proc::{self, Version};
use crate::brain::registry::{self, Availability, InstalledAgent, Registry, RegistryAgent, RegistrySource};
use crate::brain::{BrainCommand, BrainStatus, InstallState};
use crate::i18n::ZH;

/// The id the direct model is stored under.
pub const DIRECT_ID: &str = "direct";

/// Where an agent comes from, as the tab offers it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AiSource {
    /// The registry
    #[default]
    Registry,
    /// The player's own command
    Custom,
    /// An API reached directly
    Direct,
}

/// The fields of the custom agent.
#[derive(Debug, Default, Clone)]
pub struct CustomForm {
    id: String,
    command: String,
    args: String,
    env: String,
    cwd: String,
}

/// The fields of the direct model.
#[derive(Debug, Default, Clone)]
pub struct DirectForm {
    provider: String,
    model: String,
    base_url: String,
    key_env: String,
}

/// What the tab holds between frames.
#[derive(Default)]
pub struct AiForm {
    /// The tab of the source
    pub source: AiSource,
    registry_asked: bool,
    node: Option<Option<Version>>,
    installed: Option<BTreeMap<String, InstalledAgent>>,
    snapshot: Option<Registry>,
    custom: CustomForm,
    direct: DirectForm,
    filled: bool,
    message: Option<String>,
}

/// The words for what can be done about an agent here.
pub fn availability_text(a: Availability) -> &'static str {
    match a {
        Availability::Installed => ZH.ai_installed,
        Availability::Ready => ZH.ai_ready,
        Availability::NeedsInstall => ZH.ai_needs_install,
        Availability::NeedsNode => ZH.ai_needs_node,
        Availability::NoChecksum => ZH.ai_no_checksum,
        Availability::Unsupported => ZH.ai_unsupported,
    }
}

/// The words for where the registry in view came from.
pub fn source_text(s: RegistrySource) -> &'static str {
    match s {
        RegistrySource::Network => ZH.ai_registry_network,
        RegistrySource::Cache => ZH.ai_registry_cache,
        RegistrySource::Snapshot => ZH.ai_registry_snapshot,
    }
}

/// Whether the agent is one that logs in with an account of its maker and may be used here only with
/// a key.
pub fn key_only(id: &str) -> bool {
    id.starts_with("claude")
}

/// Whether a way of logging in is by key; the agents that are key-only offer only these.
pub fn allowed_login(agent_id: &str, m: &AuthMethodInfo) -> bool {
    if !key_only(agent_id) {
        return true;
    }
    let text = format!("{} {}", m.id, m.name).to_ascii_lowercase();
    text.contains("key") || text.contains("api")
}

/// The custom agent's settings from the form's fields.
pub fn custom_spec(f: &CustomForm) -> Result<(String, AgentSpec), String> {
    let id = f.id.trim();
    if id.is_empty() || f.command.trim().is_empty() {
        return Err(format!("{} / {}", ZH.ai_custom_id, ZH.ai_custom_command));
    }
    let env = f
        .env
        .lines()
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        .filter(|(k, _)| !k.is_empty())
        .collect();
    Ok((
        id.to_string(),
        AgentSpec::Custom {
            command: f.command.trim().to_string(),
            args: f.args.split_whitespace().map(str::to_string).collect(),
            env,
            cwd: Some(f.cwd.trim()).filter(|c| !c.is_empty()).map(PathBuf::from),
        },
    ))
}

/// The direct model's settings from the form's fields.
pub fn direct_spec(f: &DirectForm) -> Result<DirectSpec, String> {
    if f.provider.trim().is_empty() || f.model.trim().is_empty() || f.key_env.trim().is_empty() {
        return Err(format!(
            "{} / {} / {}",
            ZH.ai_direct_provider, ZH.ai_direct_model, ZH.ai_direct_key
        ));
    }
    Ok(DirectSpec {
        provider: f.provider.trim().to_string(),
        model: f.model.trim().to_string(),
        base_url: Some(f.base_url.trim()).filter(|u| !u.is_empty()).map(str::to_string),
        key_env: f.key_env.trim().to_string(),
    })
}

impl AiForm {
    fn fill_from(&mut self, cfg: &AiConfig) {
        if self.filled {
            return;
        }
        self.filled = true;
        if let Some((
            id,
            AgentSpec::Custom {
                command,
                args,
                env,
                cwd,
            },
        )) = cfg.agents.iter().find(|(_, a)| matches!(a, AgentSpec::Custom { .. }))
        {
            self.custom = CustomForm {
                id: id.clone(),
                command: command.clone(),
                args: args.join(" "),
                env: env
                    .iter()
                    .map(|(k, v)| format!("{k}={v}"))
                    .collect::<Vec<_>>()
                    .join("\n"),
                cwd: cwd.as_ref().map(|c| c.display().to_string()).unwrap_or_default(),
            };
        }
        if let Some((_, d)) = cfg.direct.iter().next() {
            self.direct = DirectForm {
                provider: d.provider.clone(),
                model: d.model.clone(),
                base_url: d.base_url.clone().unwrap_or_default(),
                key_env: d.key_env.clone(),
            };
        }
        self.source = match cfg.selected() {
            Selected::Direct(_) => AiSource::Direct,
            Selected::Agent(id) if matches!(cfg.agents.get(&id), Some(AgentSpec::Custom { .. })) => AiSource::Custom,
            _ => AiSource::Registry,
        };
    }

    /// Forgets what was read so that it is read again (the account changed, the tab was opened).
    pub fn reset(&mut self) {
        self.filled = false;
        self.node = None;
        self.installed = None;
        self.message = None;
    }
}

/// Draws the tab.
pub fn show(app: &mut ChanApp, ui: &mut Ui) {
    let cfg = app.ai.cfg.clone();
    app.settings.ai.fill_from(&cfg);
    if !app.settings.ai.registry_asked {
        app.settings.ai.registry_asked = true;
        app.brain.send(BrainCommand::RefreshRegistry {
            exe_dir: app.ai.exe_dir().map(std::path::Path::to_path_buf),
            fetch: true,
        });
    }
    ui.horizontal(|ui| {
        for (src, label) in [
            (AiSource::Registry, ZH.ai_src_registry),
            (AiSource::Custom, ZH.ai_src_custom),
            (AiSource::Direct, ZH.ai_src_direct),
        ] {
            ui.selectable_value(&mut app.settings.ai.source, src, label);
        }
    });
    let logged_in = app.ai.work_dir().is_some();
    ui.add_enabled_ui(logged_in, |ui| {
        let mut own = app.ai.account_file;
        if ui.checkbox(&mut own, ZH.ai_account_override).changed() {
            let result = app.ai.set_account_file(own);
            app.settings.ai.message = result.err().map(|e| e.to_string());
            reconnect(app);
        }
    });
    if !logged_in {
        ui.label(RichText::new(ZH.ai_need_login).color(theme::HINT));
    }
    ui.separator();
    let mut apply: Option<AiConfig> = None;
    match app.settings.ai.source {
        AiSource::Registry => apply = registry_tab(app, ui, &cfg),
        AiSource::Custom => apply = custom_tab(app, ui, &cfg),
        AiSource::Direct => apply = direct_tab(app, ui, &cfg).or(apply),
    }
    if let Some(new_cfg) = apply {
        let result = app.ai.save(new_cfg);
        app.settings.ai.message = Some(match result {
            Ok(()) => ZH.ai_saved.to_string(),
            Err(e) => format!("{}: {e}", ZH.settings_save_failed),
        });
        reconnect(app);
    }
    if let Some(m) = &app.settings.ai.message {
        ui.label(RichText::new(m).color(theme::HINT));
    }
    ui.separator();
    status_section(app, ui);
}

fn reconnect(app: &mut ChanApp) {
    app.settings.ai.reset();
    app.connect_ai();
}

fn registry_tab(app: &mut ChanApp, ui: &mut Ui, cfg: &AiConfig) -> Option<AiConfig> {
    if app.settings.ai.node.is_none() {
        app.settings.ai.node = Some(proc::node_version());
    }
    if app.settings.ai.installed.is_none() {
        let dir = app.ai.exe_dir().map(|d| d.join("agents"));
        app.settings.ai.installed = Some(dir.map(|d| registry::read_installed(&d)).unwrap_or_default());
    }
    if app.settings.ai.snapshot.is_none() {
        app.settings.ai.snapshot = Some(Registry {
            agents: registry::parse(registry::SNAPSHOT).map(|(a, _)| a).unwrap_or_default(),
            source: RegistrySource::Snapshot,
        });
    }
    if app.brain.installs.values().any(|s| matches!(s, InstallState::Done)) {
        app.settings.ai.installed = None;
    }
    let registry = app
        .brain
        .registry
        .clone()
        .or_else(|| app.settings.ai.snapshot.clone())
        .unwrap_or(Registry {
            agents: Vec::new(),
            source: RegistrySource::Snapshot,
        });
    let node = app.settings.ai.node.flatten();
    let installed = app.settings.ai.installed.clone().unwrap_or_default();
    let platform = registry::current_platform();
    ui.horizontal(|ui| {
        ui.label(RichText::new(source_text(registry.source)).color(theme::HINT));
        if ui.button(ZH.ai_refresh).clicked() {
            app.settings.ai.node = None;
            app.brain.send(BrainCommand::RefreshRegistry {
                exe_dir: app.ai.exe_dir().map(std::path::Path::to_path_buf),
                fetch: true,
            });
        }
    });
    let recommended: Vec<&RegistryAgent> = registry::recommended(&registry, &platform, node, &installed);
    let mut chosen: Option<String> = None;
    let mut install: Option<String> = None;
    ui.strong(ZH.ai_recommended);
    for a in &recommended {
        agent_row(app, ui, a, node, &platform, &installed, cfg, &mut chosen, &mut install);
    }
    egui::CollapsingHeader::new(ZH.ai_all).show(ui, |ui| {
        egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
            for a in &registry.agents {
                agent_row(app, ui, a, node, &platform, &installed, cfg, &mut chosen, &mut install);
            }
        });
    });
    if let Some(id) = install {
        app.brain.installs.insert(id.clone(), InstallState::Running(0));
        app.brain.send(BrainCommand::InstallAgent {
            id,
            exe_dir: app.ai.exe_dir().map(std::path::Path::to_path_buf),
        });
    }
    chosen.map(|id| {
        let mut c = cfg.clone();
        c.agents.insert(id.clone(), AgentSpec::Registry);
        c.default = id;
        c
    })
}

#[allow(clippy::too_many_arguments)]
fn agent_row(
    app: &ChanApp,
    ui: &mut Ui,
    a: &RegistryAgent,
    node: Option<Version>,
    platform: &str,
    installed: &BTreeMap<String, InstalledAgent>,
    cfg: &AiConfig,
    chosen: &mut Option<String>,
    install: &mut Option<String>,
) {
    let avail = registry::usable_here(a, node, platform, installed);
    let in_use = cfg.selected() == Selected::Agent(a.id.clone());
    let has_key = !key_only(&a.id) || app.ai.env.is_set("ANTHROPIC_API_KEY");
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(&a.name).strong());
        ui.label(RichText::new(format!("{} · {}", a.version, a.license)).color(theme::HINT));
        ui.label(availability_text(avail));
        if key_only(&a.id) {
            ui.label(RichText::new(ZH.ai_claude_note).color(theme::HINT));
        }
        match app.brain.installs.get(&a.id) {
            Some(InstallState::Running(p)) => {
                ui.label(format!("{} {p}%", ZH.ai_installing));
            }
            Some(InstallState::Failed(e)) => {
                ui.label(RichText::new(format!("{}: {e}", ZH.ai_install_failed)).color(theme::WARN));
            }
            _ => {}
        }
        if avail == Availability::NeedsInstall
            && !matches!(app.brain.installs.get(&a.id), Some(InstallState::Running(_)))
            && ui.button(ZH.ai_install).clicked()
        {
            *install = Some(a.id.clone());
        }
        let can_select = matches!(avail, Availability::Installed | Availability::Ready) && has_key;
        if in_use {
            ui.label(RichText::new(ZH.ai_in_use).color(theme::OK));
        } else if ui
            .add_enabled(can_select, egui::Button::new(ZH.ai_select))
            .on_disabled_hover_text(if has_key { "" } else { ZH.ai_claude_need_key })
            .clicked()
        {
            *chosen = Some(a.id.clone());
        }
    });
    if !a.description.is_empty() {
        ui.label(RichText::new(&a.description).small().color(theme::HINT));
    }
}

fn custom_tab(app: &mut ChanApp, ui: &mut Ui, cfg: &AiConfig) -> Option<AiConfig> {
    let f = &mut app.settings.ai.custom;
    egui::Grid::new("kc_ai_custom").num_columns(2).show(ui, |ui| {
        ui.label(ZH.ai_custom_id);
        ui.text_edit_singleline(&mut f.id);
        ui.end_row();
        ui.label(ZH.ai_custom_command);
        ui.text_edit_singleline(&mut f.command);
        ui.end_row();
        ui.label(ZH.ai_custom_args);
        ui.text_edit_singleline(&mut f.args);
        ui.end_row();
        ui.label(ZH.ai_custom_env);
        ui.add(egui::TextEdit::multiline(&mut f.env).desired_rows(3));
        ui.end_row();
        ui.label(ZH.ai_custom_cwd);
        ui.text_edit_singleline(&mut f.cwd);
        ui.end_row();
    });
    let form = f.clone();
    if ui.button(ZH.ai_select).clicked() {
        return match custom_spec(&form) {
            Ok((id, spec)) => {
                let mut c = cfg.clone();
                c.agents.insert(id.clone(), spec);
                c.default = id;
                Some(c)
            }
            Err(e) => {
                app.settings.ai.message = Some(e);
                None
            }
        };
    }
    None
}

fn direct_tab(app: &mut ChanApp, ui: &mut Ui, cfg: &AiConfig) -> Option<AiConfig> {
    let f = &mut app.settings.ai.direct;
    egui::Grid::new("kc_ai_direct").num_columns(2).show(ui, |ui| {
        ui.label(ZH.ai_direct_provider);
        ui.text_edit_singleline(&mut f.provider);
        ui.end_row();
        ui.label(ZH.ai_direct_model);
        ui.text_edit_singleline(&mut f.model);
        ui.end_row();
        ui.label(ZH.ai_direct_base);
        ui.text_edit_singleline(&mut f.base_url);
        ui.end_row();
        ui.label(ZH.ai_direct_key);
        ui.text_edit_singleline(&mut f.key_env);
        ui.end_row();
    });
    let form = f.clone();
    let key_state = if form.key_env.trim().is_empty() {
        None
    } else {
        Some(app.ai.env.is_set(form.key_env.trim()))
    };
    if let Some(set) = key_state {
        let (text, color) = if set {
            (ZH.ai_key_set, theme::OK)
        } else {
            (ZH.ai_key_unset, theme::WARN)
        };
        ui.label(RichText::new(format!("{}: {text}", form.key_env.trim())).color(color));
    }
    let mut out = None;
    ui.horizontal(|ui| {
        if ui.button(ZH.ai_select).clicked() {
            match direct_spec(&form) {
                Ok(spec) => {
                    let mut c = cfg.clone();
                    c.direct.insert(DIRECT_ID.to_string(), spec);
                    c.default = DIRECT_ID.to_string();
                    out = Some(c);
                }
                Err(e) => app.settings.ai.message = Some(e),
            }
        }
        if ui.button(ZH.ai_direct_models).clicked() {
            app.brain.send(BrainCommand::RefreshModels);
        }
    });
    match &app.brain.models {
        Some(Ok(models)) => {
            ui.label(format!("{}：{}", ZH.ai_models_found, models.len()));
            egui::ScrollArea::vertical().max_height(120.0).show(ui, |ui| {
                for m in models {
                    if ui.selectable_label(app.settings.ai.direct.model == *m, m).clicked() {
                        app.settings.ai.direct.model = m.clone();
                    }
                }
            });
        }
        Some(Err(e)) => {
            ui.label(RichText::new(e).color(theme::WARN));
        }
        None => {}
    }
    out
}

fn status_section(app: &mut ChanApp, ui: &mut Ui) {
    let agent = match &app.brain.status {
        BrainStatus::Ready { agent_name, .. } => agent_name.clone(),
        _ => String::new(),
    };
    let (color, text) = crate::ui::chat_panel::status_light(&app.brain.status, app.brain.running.is_some());
    let who = if agent.is_empty() { ZH.ai_label } else { agent.as_str() };
    ui.horizontal(|ui| {
        ui.label(RichText::new("●").color(color));
        ui.label(format!("{who}：{text}"));
        if !matches!(app.brain.status, BrainStatus::Connecting) && ui.button(ZH.ai_connect).clicked() {
            app.connect_ai();
        }
    });
    ui.label(RichText::new(ZH.ai_key_help).color(theme::HINT));
    let u = app.brain.usage;
    ui.label(format!(
        "{} {}  {} {}  {} {}",
        ZH.ai_usage_turns, u.turns, ZH.ai_usage_in, u.tokens_in, ZH.ai_usage_out, u.tokens_out
    ));
    for n in &app.ai.notes {
        ui.label(RichText::new(n).small().color(theme::WARN));
    }
    ui.label(RichText::new(ZH.ai_privacy).color(theme::HINT));
    if let Some(ws) = &app.chan.workspace {
        let dir = ws.dir().join("sessions");
        if ui.button(ZH.ai_view_sent).clicked() {
            open_folder(&dir);
        }
    }
}

/// Opens `dir` in the system's file manager.
pub fn open_folder(dir: &std::path::Path) {
    let program = if cfg!(windows) {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    if let Err(e) = std::process::Command::new(program).arg(dir).spawn() {
        tracing::warn!("chan.ui: open.folder.failed err=\"{e}\"");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_custom_form_makes_a_custom_agent_with_its_references_kept() {
        let f = CustomForm {
            id: " my-claude ".into(),
            command: "npx".into(),
            args: "-y  claude-agent-acp".into(),
            env: "ANTHROPIC_API_KEY=${env:ANTHROPIC_API_KEY}\nbad line\n=x".into(),
            cwd: "".into(),
        };
        let (id, spec) = custom_spec(&f).unwrap();
        assert_eq!(id, "my-claude");
        match spec {
            AgentSpec::Custom {
                command,
                args,
                env,
                cwd,
            } => {
                assert_eq!(command, "npx");
                assert_eq!(args, ["-y", "claude-agent-acp"]);
                assert_eq!(env.len(), 1);
                assert_eq!(env["ANTHROPIC_API_KEY"], "${env:ANTHROPIC_API_KEY}");
                assert_eq!(cwd, None);
            }
            other => panic!("{other:?}"),
        }
        assert!(custom_spec(&CustomForm::default()).is_err());
    }

    #[test]
    fn the_direct_form_needs_a_provider_a_model_and_a_key_name() {
        let f = DirectForm {
            provider: "kimi".into(),
            model: "m".into(),
            base_url: " ".into(),
            key_env: "MOONSHOT_API_KEY".into(),
        };
        let d = direct_spec(&f).unwrap();
        assert_eq!(d.base_url, None);
        assert!(direct_spec(&DirectForm::default()).is_err());
    }

    #[test]
    fn a_key_only_agent_offers_only_the_key_ways_of_logging_in() {
        let m = |id: &str, name: &str| AuthMethodInfo {
            id: id.into(),
            name: name.into(),
            description: None,
            terminal: false,
        };
        assert!(key_only("claude-acp"));
        assert!(!key_only("kimi-code"));
        assert!(!allowed_login("claude-acp", &m("claude-login", "Claude account")));
        assert!(allowed_login("claude-acp", &m("api-key", "API key")));
        assert!(allowed_login("kimi-code", &m("login", "Log in")));
    }
}
