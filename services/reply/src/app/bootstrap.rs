//! Command-line arguments and configuration loading.
//!
//! ```text
//! kunlun-reply [--config <path>]
//! ```
//!
//! Without `--config`, read `{KUNLUN_CONFIG_DIR}/reply/reply.toml`, defaulting to
//! `./configs/dev/reply/reply.toml` when the environment variable is unset.

use std::path::{Path, PathBuf};

use crate::app::error::ReplyError;
use crate::config::ReplyConfig;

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
    "kunlun-reply: Kunlun report service\n\nUsage: kunlun-reply [--config <path>]\n\n  --config <path>  Configuration file path (default: {KUNLUN_CONFIG_DIR}/reply/reply.toml, or ./configs/dev/reply/reply.toml when unset)\n  -h, --help       Show help\n  -V, --version    Show version\n";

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
    Ok(CliCommand::Run {
        config: config.unwrap_or_else(|| kunlun_common::config::service_config_path("reply")),
    })
}

/// Read and validate the configuration file.
pub fn load_config(path: &Path) -> Result<ReplyConfig, ReplyError> {
    let cfg: ReplyConfig = kunlun_common::config::load_toml(path)?;
    cfg.validate()
        .map_err(|e| ReplyError::Config(format!("{}: {e}", path.display())))?;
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
        assert_eq!(parse_args(["--help"]).unwrap(), CliCommand::Help);
        assert_eq!(parse_args(["-V"]).unwrap(), CliCommand::Version);
        assert!(parse_args(["--config"]).is_err());
        assert!(parse_args(["--bogus"]).is_err());
    }

    #[test]
    fn default_path_follows_service_convention() {
        match parse_args(Vec::<String>::new()).unwrap() {
            CliCommand::Run { config } => {
                assert!(config.ends_with(Path::new("reply").join("reply.toml")));
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn load_config_reports_missing_file_and_invalid_values() {
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(
            load_config(&dir.path().join("none.toml")),
            Err(ReplyError::Config(_))
        ));
        let p = dir.path().join("r.toml");
        std::fs::write(&p, "[reply_seq]\nincrement_max = 0\n").unwrap();
        assert!(matches!(load_config(&p), Err(ReplyError::Config(_))));
        std::fs::write(&p, "[intake]\nbind = \"127.0.0.1:1\"\n").unwrap();
        assert_eq!(load_config(&p).unwrap().intake.bind, "127.0.0.1:1");
    }
}
