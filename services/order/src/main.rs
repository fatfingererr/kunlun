//! `kunlun-order` executable: parse CLI options, load configuration and logging, start service, and shut down in order on signal.

use anyhow::Result;
use clap::Parser;
use kunlun_order::app::{load_config_and_init_logging, Args, OrderApp};

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
    // Load `.env` before any config file so `${...}` references resolve.
    let env_file = kunlun_common::config::init_dotenv()?;
    let loaded = load_config_and_init_logging(&args)?;
    tracing::info!("order.main: {}", env_file.log_fields());
    let app = OrderApp::start(loaded.config).await?;
    app.run().await
}
