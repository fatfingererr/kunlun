//! Startup phase one: CLI, configuration, logging, and global `[redundant_channel]` injection.

use std::path::PathBuf;

use anyhow::Result;
use clap::Parser;
use tracing::info;

use crate::config::OrderConfig;

/// Command-line arguments.
#[derive(Parser, Debug, Clone)]
#[command(
    name = "kunlun-order",
    about = "Kunlun order service: receive orders, determine markets, simulate matching, and emit FIX reports"
)]
pub struct Args {
    /// Configuration path; defaults to `$KUNLUN_CONFIG_DIR/order/order.toml` under `./configs/dev`.
    #[arg(short = 'c', long = "config")]
    pub config: Option<PathBuf>,
}

/// Loaded configuration.
#[derive(Debug, Clone)]
pub struct LoadedConfig {
    /// Configuration file path.
    pub path: PathBuf,
    /// Configuration.
    pub config: OrderConfig,
}

/// Load configuration, initialize logging, and inject channel settings.
pub fn load_config_and_init_logging(args: &Args) -> Result<LoadedConfig> {
    let path = args.config.clone().unwrap_or_else(OrderConfig::default_path);
    let config = OrderConfig::load(&path)?;
    kunlun_common::logging::init_logging(&config.logging);
    kunlun_common::redundant_channel_config::set_global(config.redundant_channel.clone());
    info!(
        "order.main: order.boot.config path=\"{}\" build.at={} bind={} data.dir=\"{}\" reply=\"{}\"",
        path.display(),
        env!("KUNLUN_BUILD_DATE"),
        config.order.bind,
        config.order.data_dir.display(),
        config.report.reply_addr
    );
    Ok(LoadedConfig { path, config })
}
