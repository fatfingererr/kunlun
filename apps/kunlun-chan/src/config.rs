//! Settings of kunlun-chan on top of the trading App's [`AppConfig`]: the embedded window's
//! adjustments of it, and `config/chan.toml` next to the executable.
//!
//! ```toml
//! # The character's name in the interface and to her AI; empty: 昆仑酱.
//! name = "昆仑酱"
//! # Folder that holds accounts/<account>/kunlun-chan; empty: the folder of the executable.
//! workspace_root = ""
//! # Rounds a day at most; absent: 60.
//! # turn_cap = 60
//! # Sounds for fills and exits (only in a build with the `sound` feature).
//! sound = false
//! # The watch strip above the chart scrolls like a ticker when it does not fit.
//! marquee = true
//! # The figure is hidden: a plain badge stands in for it, with no animation and no faces.
//! hide_character = false
//!
//! [pause]
//! # Pausing cancels her open and queued orders.
//! cancel_orders = false
//!
//! [explain]
//! # How fast she explains a reply: "slow", "normal" or "fast".
//! speed = "normal"
//! # How hard her AI thinks about a script: "high" (better) or "low" (faster).
//! effort = "high"
//! ```
//!
//! Keys the program does not know are passed over, and a word a key does not know is read as its
//! default.

use std::io;
use std::path::{Path, PathBuf};

use kunlun_client::Lang;

use crate::brain::{Effort, DEFAULT_EFFORT};
use crate::chan::explain::player::Speed;
use crate::chan::pause::PauseCfg;
use crate::i18n::{clean_name, DEFAULT_NAME};
use kunlun_trading_app::config::AppConfig;
use kunlun_trading_app::model::cache_file::write_replacing;
use serde::Deserialize;

/// Folder of the settings file, next to the executable.
const CONFIG_DIR: &str = "config";
/// Name of the settings file.
pub const FILE: &str = "chan.toml";

/// The trading App's settings as the embedded window needs them: the language is Simplified Chinese
/// (the only interface language) and no check for a newer version is made at start, because this
/// window never draws the About window or the status bar that hold the update controls and the
/// update channel is the trading App's.
pub fn embedded_config(mut cfg: AppConfig) -> AppConfig {
    cfg.lang = Lang::ZhCn;
    cfg.update_check = false;
    cfg
}

/// The environment variable that turns the development menu on.
pub const DEBUG_ENV: &str = "KUNLUN_CHAN_DEBUG";

/// Whether the value of [`DEBUG_ENV`] turns the development menu on: any value but empty, `0` and
/// `false`.
pub fn debug_enabled(value: Option<&str>) -> bool {
    value.is_some_and(|v| {
        let v = v.trim();
        !(v.is_empty() || v == "0" || v.eq_ignore_ascii_case("false"))
    })
}

/// How she explains a reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExplainCfg {
    /// How long a sentence stays
    pub speed: Speed,
    /// How hard her AI is asked to think about a script
    pub effort: Effort,
}

impl Default for ExplainCfg {
    fn default() -> Self {
        ExplainCfg {
            speed: Speed::Normal,
            effort: DEFAULT_EFFORT,
        }
    }
}

/// The settings of kunlun-chan itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChanConfig {
    /// The character's name in the interface (outside the settings window) and to her AI
    pub name: String,
    /// Folder that holds `accounts/<account>/kunlun-chan`; `None` for the folder of the executable
    pub workspace_root: Option<PathBuf>,
    /// The development menu is shown (set from [`DEBUG_ENV`], not kept in the file)
    pub debug: bool,
    /// What a pause does besides stopping the rounds
    pub pause: PauseCfg,
    /// Rounds a day at most; `None`: the schedule's own cap
    pub turn_cap: Option<u32>,
    /// Sounds are played for fills and exits (only a build with the `sound` feature plays them)
    pub sound: bool,
    /// The watch strip above the chart scrolls like a ticker when it does not fit
    pub marquee: bool,
    /// The figure is hidden: the left column shows a plain badge, nothing is animated or decoded
    pub hide_character: bool,
    /// How she explains a reply
    pub explain: ExplainCfg,
}

impl Default for ChanConfig {
    fn default() -> Self {
        ChanConfig {
            name: DEFAULT_NAME.to_string(),
            workspace_root: None,
            debug: false,
            pause: PauseCfg::default(),
            turn_cap: None,
            sound: false,
            marquee: true,
            hide_character: false,
            explain: ExplainCfg::default(),
        }
    }
}

/// What the file holds.
#[derive(Debug, Default, Deserialize)]
struct ChanFile {
    #[serde(default)]
    name: String,
    #[serde(default)]
    workspace_root: String,
    #[serde(default)]
    turn_cap: Option<u32>,
    #[serde(default)]
    sound: bool,
    #[serde(default = "yes")]
    marquee: bool,
    #[serde(default)]
    hide_character: bool,
    #[serde(default)]
    pause: PauseFile,
    #[serde(default)]
    explain: ExplainFile,
}

/// The `[explain]` table. A value of any kind is accepted here, so that a wrong one costs only its
/// own setting.
#[derive(Debug, Default, Deserialize)]
struct ExplainFile {
    #[serde(default)]
    speed: Option<toml::Value>,
    #[serde(default)]
    effort: Option<toml::Value>,
}

impl ExplainFile {
    fn read(&self) -> ExplainCfg {
        let word = |v: &Option<toml::Value>| v.as_ref().and_then(toml::Value::as_str).map(str::to_string);
        ExplainCfg {
            speed: word(&self.speed)
                .and_then(|w| Speed::from_setting(&w))
                .unwrap_or_default(),
            effort: word(&self.effort)
                .and_then(|w| Effort::from_setting(&w))
                .unwrap_or(DEFAULT_EFFORT),
        }
    }
}

/// The `[pause]` table.
#[derive(Debug, Default, Deserialize)]
struct PauseFile {
    #[serde(default)]
    cancel_orders: bool,
}

fn yes() -> bool {
    true
}

impl ChanConfig {
    /// The file kept for the executable in `exe_dir`.
    pub fn file_in(exe_dir: &Path) -> PathBuf {
        exe_dir.join(CONFIG_DIR).join(FILE)
    }

    /// Reads the settings next to the executable; defaults without a file, and with a note for the
    /// log when the file cannot be read.
    pub fn load(exe_dir: Option<&Path>) -> (Self, Vec<String>) {
        let Some(dir) = exe_dir else {
            return (Self::default(), Vec::new());
        };
        let path = Self::file_in(dir);
        match std::fs::read_to_string(&path) {
            Ok(text) => Self::parse(&text, &path),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (Self::default(), Vec::new()),
            Err(e) => (
                Self::default(),
                vec![format!(
                    "config.chan.unreadable path=\"{}\" err=\"{e}\"",
                    path.display()
                )],
            ),
        }
    }

    /// The settings of the text `text` read from `path`.
    fn parse(text: &str, path: &Path) -> (Self, Vec<String>) {
        match toml::from_str::<ChanFile>(text) {
            Ok(file) => {
                let root = file.workspace_root.trim();
                let workspace_root = (!root.is_empty()).then(|| PathBuf::from(root));
                (
                    ChanConfig {
                        name: clean_name(&file.name),
                        workspace_root,
                        debug: false,
                        pause: PauseCfg {
                            cancel_orders: file.pause.cancel_orders,
                        },
                        turn_cap: file.turn_cap.filter(|c| *c > 0),
                        sound: file.sound,
                        marquee: file.marquee,
                        hide_character: file.hide_character,
                        explain: file.explain.read(),
                    },
                    Vec::new(),
                )
            }
            Err(e) => {
                let note = format!(
                    "config.chan.invalid path=\"{}\" err=\"{}\"",
                    path.display(),
                    e.message().replace('"', "'")
                );
                (Self::default(), vec![note])
            }
        }
    }

    /// Writes the settings next to the executable.
    pub fn save(&self, exe_dir: Option<&Path>) -> io::Result<()> {
        let dir = exe_dir
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "the folder of the executable is unknown"))?;
        let root = self
            .workspace_root
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let cap = self
            .turn_cap
            .map_or_else(|| "# turn_cap = 60".to_string(), |c| format!("turn_cap = {c}"));
        let text = format!(
            "# The character's name in the interface and to her AI; empty: 昆仑酱.
name = {}
# Folder that holds accounts/<account>/kunlun-chan; empty: the folder of the executable.
workspace_root = {}
# Rounds a day at most; absent: 60.
{cap}
# Sounds for fills and exits (only in a build with the `sound` feature).
sound = {}
# The watch strip above the chart scrolls like a ticker when it does not fit.
marquee = {}
# The figure is hidden: a plain badge stands in for it, with no animation and no faces.
hide_character = {}
[pause]
# Pausing cancels her open and queued orders.
cancel_orders = {}
[explain]
# How fast she explains a reply: \"slow\", \"normal\" or \"fast\".
speed = \"{}\"
# How hard her AI thinks about a script: \"high\" (better) or \"low\" (faster).
effort = \"{}\"
",
            toml::Value::String(clean_name(&self.name)),
            toml::Value::String(root),
            self.sound,
            self.marquee,
            self.hide_character,
            self.pause.cancel_orders,
            self.explain.speed.as_str(),
            self.explain.effort.as_str(),
        );
        write_replacing(&Self::file_in(dir), &text)
    }

    /// The folder that holds the accounts' working folders: the setting, else the folder of the
    /// executable, else the current folder.
    pub fn root(&self, exe_dir: Option<&Path>) -> PathBuf {
        self.workspace_root
            .clone()
            .or_else(|| exe_dir.map(Path::to_path_buf))
            .unwrap_or_else(|| PathBuf::from("."))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kunlun_trading_app::config::choose_env_file;

    #[test]
    fn the_development_menu_is_on_only_for_a_value_that_means_yes() {
        assert!(!debug_enabled(None));
        for off in ["", " ", "0", "false", "FALSE"] {
            assert!(!debug_enabled(Some(off)), "{off:?}");
        }
        for on in ["1", "true", "yes", "on"] {
            assert!(debug_enabled(Some(on)), "{on:?}");
        }
        // The file never turns it on.
        let (cfg, _) = ChanConfig::parse(
            "workspace_root = \"x\"
",
            Path::new("chan.toml"),
        );
        assert!(!cfg.debug);
    }

    #[test]
    fn chan_config_reads_and_writes_chan_toml() {
        let dir = tempfile::tempdir().unwrap();
        let exe = Some(dir.path());
        // No file: the defaults, the folder of the executable is the root.
        let (cfg, notes) = ChanConfig::load(exe);
        assert_eq!((cfg.clone(), notes), (ChanConfig::default(), vec![]));
        assert_eq!(cfg.root(exe), dir.path());
        // A root survives a write and a read, also one with backslashes and quotes.
        for root in ["C:\\data\\kunlun \"quoted\"", "/srv/kunlun"] {
            let cfg = ChanConfig {
                workspace_root: Some(PathBuf::from(root)),
                ..ChanConfig::default()
            };
            cfg.save(exe).unwrap();
            let (back, notes) = ChanConfig::load(exe);
            assert_eq!((back.clone(), notes), (cfg, vec![]), "{root}");
            assert_eq!(back.root(exe), PathBuf::from(root));
        }
        // The rest of the settings survive too.
        let cfg = ChanConfig {
            pause: PauseCfg { cancel_orders: true },
            turn_cap: Some(3),
            hide_character: true,
            name: "小美 二号".to_string(),
            ..ChanConfig::default()
        };
        cfg.save(exe).unwrap();
        assert_eq!(ChanConfig::load(exe), (cfg.clone(), vec![]));
        let text = std::fs::read_to_string(ChanConfig::file_in(dir.path())).unwrap();
        assert!(!text.contains("target") && !text.contains("stop"), "{text}");
        // A file that still holds the keys of targets and stops reads as it would without them.
        std::fs::write(
            ChanConfig::file_in(dir.path()),
            format!("target_action = \"decide\"\n{text}").replace("[pause]\n", "[pause]\nstops_continue = false\n"),
        )
        .unwrap();
        assert_eq!(ChanConfig::load(exe), (cfg, vec![]));
        // A file without the keys shows the figure and names her 昆仑酱; a blank name is that too.
        std::fs::write(ChanConfig::file_in(dir.path()), "marquee = false").unwrap();
        assert!(!ChanConfig::load(exe).0.hide_character);
        assert_eq!(ChanConfig::load(exe).0.name, "昆仑酱");
        std::fs::write(ChanConfig::file_in(dir.path()), "name = '  '").unwrap();
        assert_eq!(ChanConfig::load(exe).0.name, "昆仑酱");
        // An empty root is the default again.
        ChanConfig::default().save(exe).unwrap();
        assert_eq!(ChanConfig::load(exe).0, ChanConfig::default());
        // A file that is not TOML is named in a note and read as the defaults.
        std::fs::write(ChanConfig::file_in(dir.path()), "workspace_root = [").unwrap();
        let (cfg, notes) = ChanConfig::load(exe);
        assert_eq!(cfg, ChanConfig::default());
        assert!(notes.iter().any(|n| n.starts_with("config.chan.invalid")), "{notes:?}");
        // Without a folder of the executable nothing is read and nothing can be saved.
        assert_eq!(ChanConfig::load(None), (ChanConfig::default(), vec![]));
        assert!(ChanConfig::default().save(None).is_err());
        assert_eq!(ChanConfig::default().root(None), PathBuf::from("."));
    }

    #[test]
    fn the_speed_and_the_effort_of_an_explanation_survive_a_write_and_unknown_words_are_the_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let exe = Some(dir.path());
        let file = ChanConfig::file_in(dir.path());
        assert_eq!(
            ChanConfig::default().explain,
            ExplainCfg {
                speed: Speed::Normal,
                effort: Effort::High
            }
        );
        for (speed, effort) in [
            (Speed::Slow, Effort::Low),
            (Speed::Fast, Effort::High),
            (Speed::Normal, Effort::Low),
        ] {
            let cfg = ChanConfig {
                explain: ExplainCfg { speed, effort },
                ..ChanConfig::default()
            };
            cfg.save(exe).unwrap();
            assert_eq!(ChanConfig::load(exe), (cfg, vec![]), "{speed:?} {effort:?}");
        }
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(
            text.contains("[explain]") && text.contains("speed = \"normal\""),
            "{text}"
        );
        // Words are read whatever their case or blanks; a word that is none of the choices is the
        // default, and one key does not hold up the other.
        std::fs::write(&file, "[explain]\nspeed = ' FAST '\neffort = 'LOW'\n").unwrap();
        let (cfg, notes) = ChanConfig::load(exe);
        assert_eq!(
            (cfg.explain.speed, cfg.explain.effort, notes),
            (Speed::Fast, Effort::Low, vec![])
        );
        std::fs::write(&file, "[explain]\nspeed = 'warp'\neffort = 'low'\n").unwrap();
        let (cfg, notes) = ChanConfig::load(exe);
        assert_eq!(
            (cfg.explain.speed, cfg.explain.effort, notes),
            (Speed::Normal, Effort::Low, vec![])
        );
        std::fs::write(&file, "marquee = false\n[explain]\nspeed = 3\neffort = 'low'\n").unwrap();
        let (cfg, notes) = ChanConfig::load(exe);
        assert_eq!(
            (cfg.explain.speed, cfg.explain.effort, cfg.marquee, notes),
            (Speed::Normal, Effort::Low, false, vec![]),
            "a value of the wrong kind costs only its own setting"
        );
        std::fs::write(&file, "marquee = true\n").unwrap();
        assert_eq!(ChanConfig::load(exe).0.explain, ExplainCfg::default());
    }

    #[test]
    fn embedded_config_turns_the_update_check_off_whatever_the_env_says() {
        let dir = tempfile::tempdir().unwrap();
        let env_file = dir.path().join(".env");
        std::fs::write(&env_file, "KUNLUN_GUI_UPDATE_CHECK=1\nKUNLUN_GUI_LANG=en\n").unwrap();
        let choice = choose_env_file(Some(env_file), None, None, dir.path(), |_| false);
        let loaded = AppConfig::load(&choice, None, dir.path(), Some(dir.path()));
        assert!(loaded.update_check, "the settings ask for the check");
        let cfg = embedded_config(loaded);
        assert!(!cfg.update_check);
        assert_eq!(cfg.lang, Lang::ZhCn);
    }
}
