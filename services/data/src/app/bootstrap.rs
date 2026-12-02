//! Command-line arguments and configuration loading.
//!
//! ```text
//! kunlun-data [--config <path>]            run the service
//! kunlun-data db-check [--config <path>]   connect once, print database facts, and exit
//! ```
//!
//! Without `--config`, read `{KUNLUN_CONFIG_DIR}/data/data.toml`, defaulting to
//! `./configs/dev/data/data.toml` when the environment variable is unset.

use std::path::{Path, PathBuf};

use crate::app::error::DataError;
use crate::config::DataConfig;

/// Parsed command-line action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliCommand {
    /// Start the service.
    Run {
        /// Configuration file path.
        config: PathBuf,
    },
    /// Connect to the database once, print a report, and exit.
    DbCheck {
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
    "kunlun-data: Kunlun data service\n\nUsage: kunlun-data [db-check] [--config <path>]\n\n  db-check         Connect to the database once, print server settings and migration status, and exit\n                   (exit code 0 when the service could run against it, 6 otherwise)\n  --config <path>  Configuration file path (default: {KUNLUN_CONFIG_DIR}/data/data.toml, or ./configs/dev/data/data.toml when unset)\n  -h, --help       Show help\n  -V, --version    Show version\n";

/// Parse command-line arguments excluding the program name.
pub fn parse_args<I, S>(args: I) -> Result<CliCommand, String>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let mut config: Option<PathBuf> = None;
    let mut db_check = false;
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
            "db-check" if !db_check => {
                db_check = true;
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
    let config = config.unwrap_or_else(|| kunlun_common::config::service_config_path("data"));
    Ok(if db_check {
        CliCommand::DbCheck { config }
    } else {
        CliCommand::Run { config }
    })
}

/// Read and validate the configuration file.
pub fn load_config(path: &Path) -> Result<DataConfig, DataError> {
    let cfg: DataConfig = kunlun_common::config::load_toml(path)?;
    cfg.validate()
        .map_err(|e| DataError::Config(format!("{}: {e}", path.display())))?;
    Ok(cfg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_commands_and_config_flag_forms() {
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
            parse_args(["db-check", "-c", "c.toml"]).unwrap(),
            CliCommand::DbCheck {
                config: PathBuf::from("c.toml")
            }
        );
        assert_eq!(
            parse_args(["--config", "d.toml", "db-check"]).unwrap(),
            CliCommand::DbCheck {
                config: PathBuf::from("d.toml")
            }
        );
        assert_eq!(parse_args(["--help"]).unwrap(), CliCommand::Help);
        assert_eq!(parse_args(["db-check", "-V"]).unwrap(), CliCommand::Version);
        assert!(parse_args(["--config"]).is_err());
        assert!(parse_args(["--bogus"]).is_err());
        assert!(parse_args(["db-check", "db-check"]).is_err());
        assert!(parse_args(["run"]).is_err());
    }

    #[test]
    fn default_path_follows_service_convention() {
        for args in [vec![], vec!["db-check"]] {
            let config = match parse_args(args).unwrap() {
                CliCommand::Run { config } | CliCommand::DbCheck { config } => config,
                other => panic!("unexpected {other:?}"),
            };
            assert!(config.ends_with(Path::new("data").join("data.toml")));
        }
    }

    #[test]
    fn load_config_reports_missing_file_and_invalid_values() {
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(
            load_config(&dir.path().join("none.toml")),
            Err(DataError::Config(_))
        ));
        let p = dir.path().join("d.toml");
        std::fs::write(&p, "[database]\nbackend = \"sqlite\"\nmax_connections = 0\n").unwrap();
        let err = load_config(&p).unwrap_err();
        assert!(matches!(err, DataError::Config(_)));
        assert_eq!(err.exit_code(), 2);
        std::fs::write(
            &p,
            "[database]\nbackend = \"sqlite\"\n[admin]\nbind = \"127.0.0.1:1\"\n",
        )
        .unwrap();
        assert_eq!(load_config(&p).unwrap().admin.bind, "127.0.0.1:1");
    }
}
