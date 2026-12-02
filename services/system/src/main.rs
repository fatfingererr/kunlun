//! `kunlun-system` entry point: parse CLI options, load configuration, initialize logging, then call [`kunlun_system::bootstrap::run`].

use kunlun_common::graceful_shutdown::wait_for_shutdown_signal;
use kunlun_common::logging::init_logging;
use kunlun_common::redundant_channel_config;
use kunlun_system::bootstrap::cli::{load_config, parse_args, run_announce, run_emergency, CliCommand, USAGE};
use tracing::{error, info};

#[tokio::main]
async fn main() {
    let code = real_main().await;
    std::process::exit(code);
}

async fn real_main() -> i32 {
    let config_path = match parse_args(std::env::args().skip(1)) {
        Ok(CliCommand::Run { config }) => config,
        Ok(CliCommand::Emergency { admin, action }) => {
            return run_emergency(&admin, &action).await;
        }
        Ok(CliCommand::Announce { admin, action }) => {
            return run_announce(&admin, &action).await;
        }
        Ok(CliCommand::Help) => {
            print!("{USAGE}");
            return 0;
        }
        Ok(CliCommand::Version) => {
            println!(
                "kunlun-system {} (build {})",
                env!("CARGO_PKG_VERSION"),
                env!("KUNLUN_BUILD_DATE")
            );
            return 0;
        }
        Err(e) => {
            eprintln!("{e}\n\n{USAGE}");
            return 2;
        }
    };
    // Load `.env` before any config file so `${...}` references resolve.
    let env_file = match kunlun_common::config::init_dotenv() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("kunlun-system: {e}");
            return 2;
        }
    };
    let cfg = match load_config(&config_path) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("kunlun-system: {e}");
            return e.exit_code();
        }
    };
    init_logging(&cfg.logging);
    redundant_channel_config::set_global(cfg.redundant_channel.clone());
    info!(
        "system.main: svc.start version={} build.at={} config=\"{}\"",
        env!("CARGO_PKG_VERSION"),
        env!("KUNLUN_BUILD_DATE"),
        config_path.display()
    );
    info!("system.main: {}", env_file.log_fields());
    match kunlun_system::bootstrap::run(cfg, wait_for_shutdown_signal()).await {
        Ok(()) => {
            info!("system.main: svc.stop");
            0
        }
        Err(e) => {
            error!("system.main: svc.failed err=\"{e}\"");
            e.exit_code()
        }
    }
}
