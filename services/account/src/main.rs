//! `kunlun-account` executable.
//!
//! ```text
//! kunlun-account [--config <path>]
//! ```
//!
//! Configuration path: `--config` → `$KUNLUN_CONFIG_DIR/account/account.toml` →
//! `configs/dev/account/account.toml`.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;

use kunlun_account::config::{resolve_config_path, AccountConfig};

/// Command-line arguments.
#[derive(Debug, Parser)]
#[command(name = "kunlun-account", version, about = "Kunlun account service")]
struct Cli {
    /// Configuration file path.
    #[arg(long)]
    config: Option<PathBuf>,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    // Load `.env` before any config file so `${...}` references resolve.
    let env_file = match kunlun_common::config::init_dotenv() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("kunlun-account: {e}");
            return ExitCode::from(2);
        }
    };
    let path = resolve_config_path(cli.config);
    let cfg = match AccountConfig::load(&path) {
        Ok(c) => c,
        Err(e) => {
            eprintln!(
                "kunlun-account: failed to load configuration file {}: {e:#}",
                path.display()
            );
            return ExitCode::from(2);
        }
    };
    kunlun_common::logging::init_logging(&cfg.logging);
    tracing::info!("account.main: {}", env_file.log_fields());
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_name("account-rt")
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("kunlun-account: failed to create runtime: {e}");
            return ExitCode::from(1);
        }
    };
    match runtime.block_on(kunlun_account::app::run(cfg)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            tracing::error!("account.main: fatal err=\"{e:#}\"");
            eprintln!("kunlun-account: {e:#}");
            ExitCode::from(1)
        }
    }
}
