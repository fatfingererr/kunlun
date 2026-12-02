//! kunlun-data binary entry point: parses the command line, loads the config, then either runs
//! the service ([`kunlun_data::app::run`]) or the one-shot `db-check`
//! ([`kunlun_data::db::check::run`]).

use kunlun_common::graceful_shutdown::wait_for_shutdown_signal;
use kunlun_common::logging::init_logging;
use kunlun_common::redundant_channel_config;
use kunlun_data::app::bootstrap::{load_config, parse_args, CliCommand, USAGE};
use kunlun_data::config::DataConfig;
use tracing::{error, info};

#[tokio::main]
async fn main() {
    let code = real_main().await;
    std::process::exit(code);
}

async fn real_main() -> i32 {
    let (config_path, db_check) = match parse_args(std::env::args().skip(1)) {
        Ok(CliCommand::Run { config }) => (config, false),
        Ok(CliCommand::DbCheck { config }) => (config, true),
        Ok(CliCommand::Help) => {
            print!("{USAGE}");
            return 0;
        }
        Ok(CliCommand::Version) => {
            println!(
                "kunlun-data {} (build {})",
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
            eprintln!("kunlun-data: {e}");
            return 2;
        }
    };
    let cfg = match load_config(&config_path) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("kunlun-data: {e}");
            return e.exit_code();
        }
    };
    if db_check {
        return run_db_check(&cfg).await;
    }
    init_logging(&cfg.logging);
    redundant_channel_config::set_global(cfg.redundant_channel.clone());
    info!(
        "data.main: svc.start version={} build.at={} config=\"{}\"",
        env!("CARGO_PKG_VERSION"),
        env!("KUNLUN_BUILD_DATE"),
        config_path.display()
    );
    info!("data.main: {}", env_file.log_fields());
    match kunlun_data::app::run(cfg, wait_for_shutdown_signal()).await {
        Ok(report) => {
            info!(
                "data.main: svc.stop log.drained={} spooled.rows={} pending.rows={} db.closed={} admin.stopped={}",
                report.log_drained, report.spooled_rows, report.pending_rows, report.db_closed, report.admin_stopped
            );
            0
        }
        Err(e) => {
            error!("data.main: svc.failed err=\"{e}\"");
            e.exit_code()
        }
    }
}

/// Print the `db-check` report to stdout; returns the exit code.
async fn run_db_check(cfg: &DataConfig) -> i32 {
    let limit = kunlun_data::db::check::overall_timeout(&cfg.database);
    match tokio::time::timeout(limit, kunlun_data::db::check::run(&cfg.database)).await {
        Ok(report) => {
            print!("{}", report.render());
            report.exit_code()
        }
        Err(_) => {
            eprintln!("kunlun-data: db-check did not finish within {} ms", limit.as_millis());
            6
        }
    }
}
