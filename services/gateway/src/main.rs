//! `kunlun-gateway` executable.
//!
//! ```text
//! kunlun-gateway [--config <path>]
//! ```
//!
//! Configuration path: `--config` > `$KUNLUN_CONFIG_DIR/gateway/gateway.toml` > `configs/dev/gateway/gateway.toml`.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use kunlun_gateway::config::{resolve_config_path, GatewayConfig};
use tracing::{error, info};

/// Kunlun gateway service.
#[derive(Debug, Parser)]
#[command(
    name = "kunlun-gateway",
    version,
    about = "Kunlun gateway service: TLS termination, dispatch relay, and market-data subscriptions"
)]
struct Cli {
    /// Configuration file path.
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
            eprintln!("kunlun-gateway: {e}");
            return ExitCode::from(2);
        }
    };
    let path = resolve_config_path(cli.config);
    let cfg = match GatewayConfig::load(&path) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("kunlun-gateway: {e}");
            return ExitCode::from(2);
        }
    };
    kunlun_common::logging::init_logging(&cfg.logging.to_logging_config());
    info!(
        "gateway.main: start version={} build.at={} config=\"{}\"",
        env!("CARGO_PKG_VERSION"),
        env!("KUNLUN_BUILD_DATE"),
        path.display()
    );
    info!("gateway.main: {}", env_file.log_fields());
    match kunlun_gateway::server::run(cfg).await {
        Ok(()) => {
            info!("gateway.main: exit.ok");
            ExitCode::SUCCESS
        }
        Err(e) => {
            error!("gateway.main: exit.error err=\"{e:#}\"");
            ExitCode::FAILURE
        }
    }
}
