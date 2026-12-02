//! kunlun-position binary entry point: parses the command line, loads the config, and runs the
//! service ([`kunlun_position::app::run`]).

use kunlun_common::graceful_shutdown::wait_for_shutdown_signal;
use kunlun_common::logging::init_logging;
use kunlun_position::app::bootstrap::{load_config, parse_args, CliCommand, USAGE};
use tracing::{error, info};

#[tokio::main]
async fn main() {
    let code = real_main().await;
    std::process::exit(code);
}

async fn real_main() -> i32 {
    let config_path = match parse_args(std::env::args().skip(1)) {
        Ok(CliCommand::Run { config }) => config,
        Ok(CliCommand::Help) => {
            print!("{USAGE}");
            return 0;
        }
        Ok(CliCommand::Version) => {
            println!(
                "kunlun-position {} (build {})",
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
            eprintln!("kunlun-position: {e}");
            return 2;
        }
    };
    let cfg = match load_config(&config_path) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("kunlun-position: {e}");
            return e.exit_code();
        }
    };
    init_logging(&cfg.logging);
    info!(
        "position.main: svc.start version={} build.at={} config=\"{}\"",
        env!("CARGO_PKG_VERSION"),
        env!("KUNLUN_BUILD_DATE"),
        config_path.display()
    );
    info!("position.main: {}", env_file.log_fields());
    match kunlun_position::app::run(cfg, wait_for_shutdown_signal()).await {
        Ok(report) => {
            info!(
                "position.main: svc.stop admin.stopped={} engine.stopped={}",
                report.admin_stopped, report.engine_stopped
            );
            0
        }
        Err(e) => {
            error!("position.main: svc.failed err=\"{e}\"");
            e.exit_code()
        }
    }
}
