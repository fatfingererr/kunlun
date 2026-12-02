//! kunlun-reply binary entry point: parses the command line, loads the config,
//! initializes logging, then hands off to [`kunlun_reply::app::run`].

use kunlun_common::graceful_shutdown::wait_for_shutdown_signal;
use kunlun_common::logging::init_logging;
use kunlun_common::redundant_channel_config;
use kunlun_reply::app::bootstrap::{load_config, parse_args, CliCommand, USAGE};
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
                "kunlun-reply {} (build {})",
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
            eprintln!("kunlun-reply: {e}");
            return 2;
        }
    };
    let cfg = match load_config(&config_path) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("kunlun-reply: {e}");
            return e.exit_code();
        }
    };
    init_logging(&cfg.logging);
    redundant_channel_config::set_global(cfg.redundant_channel.clone());
    info!(
        "reply.main: svc.start version={} build.at={} config=\"{}\"",
        env!("CARGO_PKG_VERSION"),
        env!("KUNLUN_BUILD_DATE"),
        config_path.display()
    );
    info!("reply.main: {}", env_file.log_fields());
    match kunlun_reply::app::run(cfg, wait_for_shutdown_signal()).await {
        Ok(report) => {
            info!(
                "reply.main: svc.stop drained={} pending={}",
                report.drained, report.pending
            );
            0
        }
        Err(e) => {
            error!("reply.main: svc.failed err=\"{e}\"");
            e.exit_code()
        }
    }
}
