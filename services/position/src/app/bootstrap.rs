//! Command-line arguments and configuration loading.
//!
//! ```text
//! kunlun-position [--config <path>]   run the service
//! ```
//!
//! Without `--config`, read `{KUNLUN_CONFIG_DIR}/position/position.toml`, defaulting to
//! `./configs/dev/position/position.toml` when the environment variable is unset.

use std::path::{Path, PathBuf};

use crate::app::error::PositionError;
use crate::config::PositionConfig;

/// Parsed command-line action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliCommand {
    /// Start the service.
    Run {
        /// Configuration file path.
        config: PathBuf,
    },
    /// Print help.
    Help,
    /// Print version.
    Version,
}

/// Help text.
pub const USAGE: &str =
    "kunlun-position: Kunlun position and PnL service\n\nUsage: kunlun-position [--config <path>]\n\n  --config <path>  Configuration file path (default: {KUNLUN_CONFIG_DIR}/position/position.toml, or ./configs/dev/position/position.toml when unset)\n  -h, --help       Show help\n  -V, --version    Show version\n";

/// Parse command-line arguments excluding the program name.
pub fn parse_args<I, S>(args: I) -> Result<CliCommand, String>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let mut config: Option<PathBuf> = None;
    let mut it = args.into_iter().map(Into::into);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                return Ok(CliCommand::Help);
            }
            "-V" | "--version" => {
                return Ok(CliCommand::Version);
            }
            "--config" | "-c" => {
                let v = it.next().ok_or_else(|| format!("{arg} requires a path"))?;
                config = Some(PathBuf::from(v));
            }
            other => {
                if let Some(v) = other.strip_prefix("--config=") {
                    config = Some(PathBuf::from(v));
                } else {
                    return Err(format!("unrecognized argument: {other}"));
                }
            }
        }
    }
    let config = config.unwrap_or_else(|| kunlun_common::config::service_config_path("position"));
    Ok(CliCommand::Run { config })
}

/// Read and validate the configuration file.
///
/// Relative file paths inside it resolve against the directory of `path`.
pub fn load_config(path: &Path) -> Result<PositionConfig, PositionError> {
    let mut cfg: PositionConfig = kunlun_common::config::load_toml(path)?;
    cfg.validate()
        .map_err(|e| PositionError::Config(format!("{}: {e}", path.display())))?;
    cfg.base_dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
    Ok(cfg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_config_flag_forms() {
        assert_eq!(
            parse_args(["--config", "a.toml"]).unwrap(),
            CliCommand::Run {
                config: PathBuf::from("a.toml")
            }
        );
        assert_eq!(
            parse_args(["--config=b.toml"]).unwrap(),
            CliCommand::Run {
                config: PathBuf::from("b.toml")
            }
        );
        assert_eq!(
            parse_args(["-c", "c.toml"]).unwrap(),
            CliCommand::Run {
                config: PathBuf::from("c.toml")
            }
        );
        assert_eq!(parse_args(["--help"]).unwrap(), CliCommand::Help);
        assert_eq!(parse_args(["-V"]).unwrap(), CliCommand::Version);
        assert!(parse_args(["--config"]).is_err());
        assert!(parse_args(["run"]).is_err());
    }

    #[test]
    fn default_path_follows_service_convention() {
        let CliCommand::Run { config } = parse_args(Vec::<String>::new()).unwrap() else {
            panic!("expected Run");
        };
        assert!(config.ends_with(Path::new("position").join("position.toml")));
    }

    #[test]
    fn load_config_reports_missing_file_and_invalid_values() {
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(
            load_config(&dir.path().join("none.toml")),
            Err(PositionError::Config(_))
        ));
        let p = dir.path().join("p.toml");
        std::fs::write(&p, "[charges]\nsource = \"report\"\n").unwrap();
        let err = load_config(&p).unwrap_err();
        assert!(matches!(err, PositionError::Config(_)));
        assert_eq!(err.exit_code(), 2);
        std::fs::write(&p, "[admin]\nbind = \"127.0.0.1:1\"\n").unwrap();
        let cfg = load_config(&p).unwrap();
        assert_eq!(cfg.admin.bind, "127.0.0.1:1");
        assert_eq!(cfg.base_dir, dir.path());
        assert_eq!(cfg.manual_marks_path(), Some(dir.path().join("marks.toml")));
    }
}
