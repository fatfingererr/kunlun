//! `ai.toml`: which agent or API the character thinks with, and the limits of a turn. One file
//! next to the executable, one in the working folder of the account; the account's tables replace
//! the global ones of the same name. Keys are never stored: a value names an environment variable
//! as `${env:NAME}`, looked up in the process environment and then in `ai.env`.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// The agent chosen when no file says otherwise.
pub const DEFAULT_AGENT: &str = "kimi-code";
/// Seconds a chat turn may go without a word from the agent.
pub const CHAT_TIMEOUT_S: u64 = 120;
/// Seconds a decision turn may go without a word from the agent.
pub const DECISION_TIMEOUT_S: u64 = 120;
/// Seconds the script of an explanation may take, silence and the whole of it alike.
pub const EXPLAIN_TIMEOUT_S: u64 = 120;
/// Days the log of what was sent is kept.
pub const SENT_LOG_DAYS: u32 = 3;
/// Name of the file of the global settings, in `<exe>/config/`.
pub const FILE: &str = "ai.toml";
/// Name of the file of the keys, in `<exe>/config/`.
pub const ENV_FILE: &str = "ai.env";

/// Where an agent comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentSpec {
    /// An entry of the agent registry; the table's name is the entry's id
    Registry,
    /// A command of the player's own
    Custom {
        /// Program name or path
        command: String,
        /// Arguments
        args: Vec<String>,
        /// Environment of the process; values may be `${env:NAME}`
        env: BTreeMap<String, String>,
        /// Working folder; `None` is the account's working folder
        cwd: Option<PathBuf>,
    },
}

/// A model reached directly through an OpenAI-compatible API.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectSpec {
    /// The family of the service (`kimi`, `moonshot`, `openai`, `anthropic`, `deepseek`, ...)
    pub provider: String,
    /// The model's name
    pub model: String,
    /// The API's base URL; empty for the provider's usual one
    pub base_url: Option<String>,
    /// The environment variable that holds the key
    pub key_env: String,
}

/// Time limits of a turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Seconds a chat turn may take
    pub chat_timeout_s: u64,
    /// Seconds a decision turn may take
    pub decision_timeout_s: u64,
    /// Seconds the script of an explanation may take, in all
    pub explain_timeout_s: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            chat_timeout_s: CHAT_TIMEOUT_S,
            decision_timeout_s: DECISION_TIMEOUT_S,
            explain_timeout_s: EXPLAIN_TIMEOUT_S,
        }
    }
}

/// What the character thinks with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiConfig {
    /// The id of the agent or the direct model in use
    pub default: String,
    /// The agents by id
    pub agents: BTreeMap<String, AgentSpec>,
    /// The direct models by id
    pub direct: BTreeMap<String, DirectSpec>,
    /// Time limits
    pub limits: Limits,
    /// A mirror of the npm registry for `npx` agents
    pub npm_registry: Option<String>,
    /// Days the log of what was sent is kept; 0 keeps none
    pub keep_sent_log_days: u32,
    /// Whether a file chose the agent: without one the character stays unconnected
    pub configured: bool,
}

impl Default for AiConfig {
    fn default() -> Self {
        AiConfig {
            default: DEFAULT_AGENT.to_string(),
            agents: BTreeMap::from([(DEFAULT_AGENT.to_string(), AgentSpec::Registry)]),
            direct: BTreeMap::new(),
            limits: Limits::default(),
            npm_registry: None,
            keep_sent_log_days: SENT_LOG_DAYS,
            configured: false,
        }
    }
}

/// What the settings point at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Selected {
    /// An agent
    Agent(String),
    /// A direct model
    Direct(String),
    /// Nothing is set up
    None,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct File {
    default: Option<String>,
    #[serde(default)]
    agents: BTreeMap<String, AgentFile>,
    #[serde(default)]
    direct: BTreeMap<String, DirectFile>,
    limits: Option<LimitsFile>,
    npm: Option<NpmFile>,
    audit: Option<AuditFile>,
}

#[derive(Debug, Serialize, Deserialize)]
struct AgentFile {
    source: String,
    command: Option<String>,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    cwd: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct DirectFile {
    provider: String,
    model: String,
    base_url: Option<String>,
    key_env: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct LimitsFile {
    decision_timeout_s: Option<u64>,
    chat_timeout_s: Option<u64>,
    explain_timeout_s: Option<u64>,
}

#[derive(Debug, Serialize, Deserialize)]
struct NpmFile {
    registry: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct AuditFile {
    keep_sent_log_days: Option<u32>,
}

fn parse_file(text: &str) -> Result<File, String> {
    toml::from_str(text).map_err(|e| e.to_string())
}

impl AgentFile {
    fn into_spec(self) -> Result<AgentSpec, String> {
        match self.source.as_str() {
            "registry" => Ok(AgentSpec::Registry),
            "custom" => {
                let command = self.command.filter(|c| !c.trim().is_empty());
                let Some(command) = command else {
                    return Err("a custom agent needs a command".to_string());
                };
                Ok(AgentSpec::Custom {
                    command,
                    args: self.args,
                    env: self.env,
                    cwd: self.cwd.filter(|c| !c.trim().is_empty()).map(PathBuf::from),
                })
            }
            other => Err(format!("unknown source {other:?}")),
        }
    }
}

impl AiConfig {
    /// The settings from the global file's text and the account file's text, each when there is
    /// one, and the notes on what could not be used. A file that does not parse counts as absent.
    pub fn load(global: Option<&str>, account: Option<&str>) -> (Self, Vec<String>) {
        let mut notes = Vec::new();
        let mut parse = |label: &str, text: Option<&str>| -> Option<File> {
            let text = text?;
            match parse_file(text) {
                Ok(f) => Some(f),
                Err(e) => {
                    notes.push(format!("ai.{label}.invalid err=\"{e}\""));
                    None
                }
            }
        };
        let global = parse("global", global);
        let account = parse("account", account);
        let mut cfg = AiConfig::default();
        let mut default: Option<String> = None;
        let mut limits = None;
        let mut npm = None;
        let mut audit = None;
        for (label, file) in [("global", global), ("account", account)] {
            let Some(file) = file else {
                continue;
            };
            cfg.configured = true;
            if file.default.is_some() {
                default = file.default;
            }
            for (id, a) in file.agents {
                match a.into_spec() {
                    Ok(spec) => {
                        cfg.agents.insert(id, spec);
                    }
                    Err(e) => notes.push(format!("ai.{label}.agent.invalid id={id} err=\"{e}\"")),
                }
            }
            for (id, d) in file.direct {
                cfg.direct.insert(
                    id,
                    DirectSpec {
                        provider: d.provider,
                        model: d.model,
                        base_url: d.base_url.filter(|u| !u.trim().is_empty()),
                        key_env: d.key_env,
                    },
                );
            }
            limits = file.limits.or(limits);
            npm = file.npm.or(npm);
            audit = file.audit.or(audit);
        }
        if let Some(d) = default {
            cfg.default = d;
        }
        if let Some(l) = limits {
            cfg.limits = Limits {
                chat_timeout_s: l.chat_timeout_s.unwrap_or(CHAT_TIMEOUT_S),
                decision_timeout_s: l.decision_timeout_s.unwrap_or(DECISION_TIMEOUT_S),
                explain_timeout_s: l.explain_timeout_s.unwrap_or(EXPLAIN_TIMEOUT_S),
            };
        }
        cfg.npm_registry = npm.and_then(|n| n.registry).filter(|r| !r.trim().is_empty());
        if let Some(days) = audit.and_then(|a| a.keep_sent_log_days) {
            cfg.keep_sent_log_days = days;
        }
        (cfg, notes)
    }

    /// What `default` names: a direct model, an agent, or nothing.
    pub fn selected(&self) -> Selected {
        if self.direct.contains_key(&self.default) {
            Selected::Direct(self.default.clone())
        } else if self.agents.contains_key(&self.default) {
            Selected::Agent(self.default.clone())
        } else {
            Selected::None
        }
    }

    /// The settings as the text of a file. Values stay as they were set: a `${env:NAME}` is
    /// written as it is, never as the key it stands for.
    pub fn to_toml(&self) -> String {
        let mut file = File {
            default: Some(self.default.clone()),
            limits: Some(LimitsFile {
                decision_timeout_s: Some(self.limits.decision_timeout_s),
                chat_timeout_s: Some(self.limits.chat_timeout_s),
                explain_timeout_s: Some(self.limits.explain_timeout_s),
            }),
            npm: self.npm_registry.clone().map(|r| NpmFile { registry: Some(r) }),
            audit: Some(AuditFile {
                keep_sent_log_days: Some(self.keep_sent_log_days),
            }),
            ..File::default()
        };
        for (id, spec) in &self.agents {
            file.agents.insert(
                id.clone(),
                match spec {
                    AgentSpec::Registry => AgentFile {
                        source: "registry".into(),
                        command: None,
                        args: Vec::new(),
                        env: BTreeMap::new(),
                        cwd: None,
                    },
                    AgentSpec::Custom {
                        command,
                        args,
                        env,
                        cwd,
                    } => AgentFile {
                        source: "custom".into(),
                        command: Some(command.clone()),
                        args: args.clone(),
                        env: env.clone(),
                        cwd: cwd.as_ref().map(|c| c.display().to_string()),
                    },
                },
            );
        }
        for (id, d) in &self.direct {
            file.direct.insert(
                id.clone(),
                DirectFile {
                    provider: d.provider.clone(),
                    model: d.model.clone(),
                    base_url: d.base_url.clone(),
                    key_env: d.key_env.clone(),
                },
            );
        }
        toml::to_string_pretty(&file).unwrap_or_default()
    }
}

/// The usual base URL of an OpenAI-compatible provider.
pub fn default_base_url(provider: &str) -> &'static str {
    match provider {
        "kimi" | "moonshot" => "https://api.moonshot.ai/v1",
        "anthropic" => "https://api.anthropic.com/v1",
        "deepseek" => "https://api.deepseek.com/v1",
        _ => "https://api.openai.com/v1",
    }
}

type ProcessEnv = Box<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// The keys the character may use: the process environment first, then the lines of `ai.env`.
pub struct AiEnv {
    file: BTreeMap<String, String>,
    process: ProcessEnv,
}

impl std::fmt::Debug for AiEnv {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AiEnv")
            .field("names", &self.file.keys().collect::<Vec<_>>())
            .finish()
    }
}

impl AiEnv {
    /// The environment of the running process and the text of `ai.env`.
    pub fn new(file_text: &str) -> Self {
        Self::with_process(file_text, |name| std::env::var(name).ok())
    }

    /// The same with another process environment.
    pub fn with_process(file_text: &str, process: impl Fn(&str) -> Option<String> + Send + Sync + 'static) -> Self {
        AiEnv {
            file: parse_env_file(file_text),
            process: Box::new(process),
        }
    }

    /// The value of `name`; empty values count as unset.
    pub fn get(&self, name: &str) -> Option<String> {
        (self.process)(name)
            .filter(|v| !v.is_empty())
            .or_else(|| self.file.get(name).cloned().filter(|v| !v.is_empty()))
    }

    /// Whether `name` has a value.
    pub fn is_set(&self, name: &str) -> bool {
        self.get(name).is_some()
    }

    /// Every value of `ai.env`.
    pub fn file_values(&self) -> impl Iterator<Item = &str> {
        self.file.values().map(String::as_str)
    }

    /// `text` with each `${env:NAME}` replaced by the value of NAME (nothing when it is unset).
    pub fn expand(&self, text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(start) = rest.find("${env:") {
            out.push_str(&rest[..start]);
            let after = &rest[start + 6..];
            match after.find('}') {
                Some(end) => {
                    out.push_str(&self.get(&after[..end]).unwrap_or_default());
                    rest = &after[end + 1..];
                }
                None => {
                    out.push_str(&rest[start..]);
                    rest = "";
                }
            }
        }
        out.push_str(rest);
        out
    }
}

fn parse_env_file(text: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim();
        let value = value
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .or_else(|| value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')))
            .unwrap_or(value);
        map.insert(key.trim().to_string(), value.to_string());
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;

    const GLOBAL: &str = r#"
default = "kimi-code"

[agents.kimi-code]
source = "registry"

[agents.my-claude]
source = "custom"
command = "npx"
args = ["-y", "claude-agent-acp"]
env = { ANTHROPIC_API_KEY = "${env:ANTHROPIC_API_KEY}" }

[direct.moonshot]
provider = "kimi"
model = "m-1"
key_env = "MOONSHOT_API_KEY"

[limits]
chat_timeout_s = 30

[npm]
registry = "https://mirror.example/npm"
"#;

    #[test]
    fn ai_config_merges_the_account_file_over_the_global_one_by_table() {
        let account = r#"
default = "moonshot"

[direct.moonshot]
provider = "openai"
model = "m-2"
key_env = "OTHER_KEY"

[limits]
decision_timeout_s = 120
"#;
        let (cfg, notes) = AiConfig::load(Some(GLOBAL), Some(account));
        assert!(notes.is_empty(), "{notes:?}");
        assert!(cfg.configured);
        assert_eq!(cfg.default, "moonshot");
        assert_eq!(cfg.selected(), Selected::Direct("moonshot".into()));
        // The whole table of the same name is the account's.
        let d = &cfg.direct["moonshot"];
        assert_eq!(
            (d.provider.as_str(), d.model.as_str(), d.key_env.as_str()),
            ("openai", "m-2", "OTHER_KEY")
        );
        // Tables the account does not name stay.
        assert!(matches!(cfg.agents["my-claude"], AgentSpec::Custom { .. }));
        assert_eq!(cfg.agents["kimi-code"], AgentSpec::Registry);
        // The account's limits table replaces the global one whole; unnamed keys take the built-in value.
        assert_eq!(
            cfg.limits,
            Limits {
                chat_timeout_s: CHAT_TIMEOUT_S,
                decision_timeout_s: 120,
                explain_timeout_s: EXPLAIN_TIMEOUT_S,
            }
        );
        // Tables only the global file has.
        assert_eq!(cfg.npm_registry.as_deref(), Some("https://mirror.example/npm"));

        // Global only: its own default and limits.
        let (cfg, _) = AiConfig::load(Some(GLOBAL), None);
        assert_eq!(cfg.selected(), Selected::Agent("kimi-code".into()));
        assert_eq!(cfg.limits.chat_timeout_s, 30);

        // No file: the built-in default, not yet chosen by anyone.
        let (cfg, notes) = AiConfig::load(None, None);
        assert!(notes.is_empty());
        assert!(!cfg.configured);
        assert_eq!(cfg.selected(), Selected::Agent(DEFAULT_AGENT.into()));
        assert_eq!(cfg.limits, Limits::default());

        // A broken file is left out with a note.
        let (cfg, notes) = AiConfig::load(Some("default = ["), Some(account));
        assert_eq!(notes.len(), 1);
        assert!(notes[0].starts_with("ai.global.invalid"));
        assert_eq!(cfg.default, "moonshot");
        let (cfg, notes) = AiConfig::load(Some("default = ["), None);
        assert_eq!(notes.len(), 1);
        assert!(!cfg.configured);

        // An agent that cannot be built is left out with a note; the others stay.
        let (cfg, notes) = AiConfig::load(
            Some("[agents.x]\nsource = \"custom\"\n[agents.y]\nsource = \"registry\""),
            None,
        );
        assert_eq!(notes.len(), 1);
        assert!(!cfg.agents.contains_key("x"));
        assert!(cfg.agents.contains_key("y"));

        // A default that names nothing selects nothing.
        let (cfg, _) = AiConfig::load(Some("default = \"nope\""), None);
        assert_eq!(cfg.selected(), Selected::None);
    }

    #[test]
    fn ai_config_expands_env_references_from_the_process_then_from_ai_env_and_never_stores_a_key() {
        let env = AiEnv::with_process(
            "# keys\nMOONSHOT_API_KEY = sk-from-file\nANTHROPIC_API_KEY=\"sk-quoted\"\nBOTH=file-value\nEMPTY=\n",
            |name| match name {
                "BOTH" => Some("process-value".to_string()),
                _ => None,
            },
        );
        assert_eq!(env.get("MOONSHOT_API_KEY").as_deref(), Some("sk-from-file"));
        assert_eq!(env.get("ANTHROPIC_API_KEY").as_deref(), Some("sk-quoted"));
        assert_eq!(env.get("BOTH").as_deref(), Some("process-value"));
        assert_eq!(env.get("EMPTY"), None);
        assert!(!env.is_set("MISSING"));
        assert_eq!(
            env.expand("a=${env:MOONSHOT_API_KEY};b=${env:BOTH};c=${env:MISSING};d=${env:open"),
            "a=sk-from-file;b=process-value;c=;d=${env:open"
        );
        // Writing the settings back keeps the reference and holds no key.
        let (cfg, _) = AiConfig::load(Some(GLOBAL), None);
        let text = cfg.to_toml();
        assert!(text.contains("${env:ANTHROPIC_API_KEY}"));
        assert!(!text.contains("sk-"));
        let (again, notes) = AiConfig::load(Some(&text), None);
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(again.agents, cfg.agents);
        assert_eq!(again.direct, cfg.direct);
        assert_eq!(again.limits, cfg.limits);
    }
}
