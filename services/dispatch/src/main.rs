//! kunlun-dispatch executable.
//!
//! ```text
//! kunlun-dispatch [--config <path>]
//! ```
//!
//! Config file path: `--config` > `$KUNLUN_CONFIG_DIR/dispatch/dispatch.toml` > `configs/dev/dispatch/dispatch.toml`.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use kunlun_dispatch::bootstrap;
use kunlun_dispatch::config::{resolve_config_path, DispatchConfig};
use tracing::{error, info};

/// kunlun dispatch service.
#[derive(Debug, Parser)]
#[command(
    name = "kunlun-dispatch",
    version,
    about = "kunlun dispatch service: client sessions, account link, and reply ingress"
)]
struct Cli {
    /// Config file path
    #[arg(short, long)]
    config: Option<PathBuf>,
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    // Load `.env` before any config file so `${...}` references resolve.
    let env_file = match kunlun_common::config::init_dotenv() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("kunlun-dispatch: {e}");
            return ExitCode::from(2);
        }
    };
    let path = resolve_config_path(cli.config);
    let cfg = match DispatchConfig::load(&path) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("kunlun-dispatch: {e}");
            return ExitCode::from(2);
        }
    };
    kunlun_common::logging::init_logging(&cfg.logging);
    info!(
        "dispatch.main: start version={} build.at={} config=\"{}\"",
        env!("CARGO_PKG_VERSION"),
        env!("KUNLUN_BUILD_DATE"),
        path.display()
    );
    info!("dispatch.main: {}", env_file.log_fields());
    match bootstrap::run(cfg).await {
        Ok(()) => {
            info!("dispatch.main: exit.ok");
            ExitCode::SUCCESS
        }
        Err(e) => {
            error!("dispatch.main: exit.error err=\"{e:#}\"");
            // stderr is unbuffered: the reason stays visible even if the last log lines are not flushed.
            eprintln!("kunlun-dispatch: {e:#}");
            ExitCode::FAILURE
        }
    }
}
