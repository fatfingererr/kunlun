//! The files of the AI settings: `ai.toml` next to the executable (and the account's own in its
//! working folder), `ai.env` with the keys, the persona in the working folder. Read when an
//! account's working folder opens and written when the player chooses an agent or a model.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::brain::config::{AiConfig, AiEnv, ENV_FILE, FILE};
use crate::brain::{persona, ConnectRequest};
use crate::i18n::{clean_name, DEFAULT_NAME};

/// The folder next to the executable the settings are kept in.
pub const CONFIG_DIR: &str = "config";

/// The AI settings in force and where they came from.
pub struct AiSetup {
    exe_dir: Option<PathBuf>,
    work_dir: Option<PathBuf>,
    /// The settings, the account's over the global ones
    pub cfg: AiConfig,
    /// What could not be used in the files
    pub notes: Vec<String>,
    /// The keys
    pub env: Arc<AiEnv>,
    /// The account has an `ai.toml` of its own
    pub account_file: bool,
    /// The name the player gave her
    pub name: String,
}

/// The path of the global `ai.toml`.
pub fn global_file(exe_dir: Option<&Path>) -> PathBuf {
    exe_dir.unwrap_or_else(|| Path::new(".")).join(CONFIG_DIR).join(FILE)
}

/// The path of `ai.env`.
pub fn env_file(exe_dir: Option<&Path>) -> PathBuf {
    exe_dir
        .unwrap_or_else(|| Path::new("."))
        .join(CONFIG_DIR)
        .join(ENV_FILE)
}

/// What the persona adds for a name the player gave her: nothing for the default one.
pub fn name_section(name: &str) -> String {
    let name = clean_name(name);
    if name == DEFAULT_NAME {
        return String::new();
    }
    format!("\n\n---\n\n## 名字\n玩家给你取的名字是「{name}」。自称、署名都用这个名字，不再叫自己{DEFAULT_NAME}。\n")
}

fn read(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

impl AiSetup {
    /// The settings for the program started from `exe_dir`, with the account's working folder
    /// `work_dir` when one is open.
    pub fn load(exe_dir: Option<&Path>, work_dir: Option<&Path>) -> Self {
        let global = read(&global_file(exe_dir));
        let account = work_dir.and_then(|d| read(&d.join(FILE)));
        let (cfg, notes) = AiConfig::load(global.as_deref(), account.as_deref());
        let env = Arc::new(AiEnv::new(&read(&env_file(exe_dir)).unwrap_or_default()));
        AiSetup {
            exe_dir: exe_dir.map(Path::to_path_buf),
            work_dir: work_dir.map(Path::to_path_buf),
            cfg,
            notes,
            env,
            account_file: account.is_some(),
            name: DEFAULT_NAME.to_string(),
        }
    }

    /// The folder of the executable.
    pub fn exe_dir(&self) -> Option<&Path> {
        self.exe_dir.as_deref()
    }

    /// The working folder.
    pub fn work_dir(&self) -> Option<&Path> {
        self.work_dir.as_deref()
    }

    /// Where the settings are written: the account's file when it has one, else the global one.
    pub fn target_file(&self) -> PathBuf {
        match (&self.work_dir, self.account_file) {
            (Some(d), true) => d.join(FILE),
            _ => global_file(self.exe_dir.as_deref()),
        }
    }

    /// Takes `cfg` as the settings and writes them.
    pub fn save(&mut self, cfg: AiConfig) -> io::Result<()> {
        let path = self.target_file();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        kunlun_trading_app::model::cache_file::write_replacing(&path, &cfg.to_toml())?;
        self.cfg = AiConfig {
            configured: true,
            ..cfg
        };
        Ok(())
    }

    /// Gives the account an `ai.toml` of its own (a copy of what is in force), or takes it away.
    pub fn set_account_file(&mut self, on: bool) -> io::Result<()> {
        let Some(dir) = self.work_dir.clone() else {
            return Ok(());
        };
        if on {
            self.account_file = true;
            let cfg = self.cfg.clone();
            self.save(cfg)
        } else {
            self.account_file = false;
            match std::fs::remove_file(dir.join(FILE)) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
                _ => {
                    let again = AiSetup::load(self.exe_dir.as_deref(), Some(&dir));
                    self.cfg = again.cfg;
                    Ok(())
                }
            }
        }
    }

    /// The persona: the files that ship with the program, with the account's `persona/` folder
    /// laid over them.
    pub fn persona(&self) -> String {
        let dir = self.work_dir.as_ref().map(|d| d.join("persona"));
        let mut text = persona::assemble(&|name| dir.as_ref().and_then(|d| read(&d.join(name))));
        text.push_str(&name_section(&self.name));
        text
    }

    /// What the connection is asked for, when an account's working folder is open.
    pub fn request(&self) -> Option<ConnectRequest> {
        Some(ConnectRequest {
            cfg: self.cfg.clone(),
            env: self.env.clone(),
            exe_dir: self.exe_dir.clone(),
            work_dir: self.work_dir.clone()?,
            persona: self.persona(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brain::config::Selected;

    #[test]
    fn the_account_file_is_read_over_the_global_one_and_written_where_it_is() {
        let exe = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        // Nothing yet: the built-in default, written to the global file.
        let mut setup = AiSetup::load(Some(exe.path()), Some(work.path()));
        assert!(!setup.cfg.configured);
        assert_eq!(setup.target_file(), exe.path().join("config").join("ai.toml"));
        let mut cfg = setup.cfg.clone();
        cfg.default = "kimi-code".into();
        setup.save(cfg).unwrap();
        assert!(exe.path().join("config").join("ai.toml").is_file());
        assert!(AiSetup::load(Some(exe.path()), Some(work.path())).cfg.configured);
        // The account takes a file of its own; what it chooses stays out of the global file.
        setup.set_account_file(true).unwrap();
        assert!(work.path().join("ai.toml").is_file());
        let mut cfg = setup.cfg.clone();
        cfg.direct.insert(
            "mine".into(),
            crate::brain::config::DirectSpec {
                provider: "kimi".into(),
                model: "m".into(),
                base_url: None,
                key_env: "K".into(),
            },
        );
        cfg.default = "mine".into();
        setup.save(cfg).unwrap();
        let again = AiSetup::load(Some(exe.path()), Some(work.path()));
        assert_eq!(again.cfg.selected(), Selected::Direct("mine".into()));
        let other = tempfile::tempdir().unwrap();
        let theirs = AiSetup::load(Some(exe.path()), Some(other.path()));
        assert_eq!(theirs.cfg.selected(), Selected::Agent("kimi-code".into()));
        // Taking the account's file away returns to the global settings.
        setup.set_account_file(false).unwrap();
        assert!(!work.path().join("ai.toml").exists());
        assert_eq!(setup.cfg.selected(), Selected::Agent("kimi-code".into()));
    }

    #[test]
    fn the_persona_takes_the_accounts_sections_and_keys_come_from_ai_env() {
        let exe = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(exe.path().join("config")).unwrap();
        std::fs::write(exe.path().join("config").join("ai.env"), "MY_KEY=sk-from-file\n").unwrap();
        std::fs::create_dir_all(work.path().join("persona")).unwrap();
        std::fs::write(
            work.path().join("persona").join("SOUL.md"),
            "## 说话风格\n- 每次十个字\n",
        )
        .unwrap();
        let setup = AiSetup::load(Some(exe.path()), Some(work.path()));
        assert!(setup.persona().contains("每次十个字"));
        assert!(setup.persona().contains("## 红线"));
        assert_eq!(setup.env.get("MY_KEY").as_deref(), Some("sk-from-file"));
        let req = setup.request().unwrap();
        assert_eq!(req.work_dir, work.path());
        assert!(AiSetup::load(Some(exe.path()), None).request().is_none());
    }

    #[test]
    fn a_name_given_is_told_to_her_ai_and_the_default_adds_nothing() {
        assert_eq!(name_section("昆仑酱"), "");
        assert_eq!(name_section("  "), "");
        let section = name_section("小美");
        assert!(section.contains("## 名字") && section.contains("「小美」"), "{section}");
    }
}
