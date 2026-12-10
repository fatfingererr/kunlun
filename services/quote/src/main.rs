//! kunlun-quote binary entry point: parses the command line, loads the config, and runs the
//! service ([`kunlun_quote::app::run`]), the source probe ([`kunlun_quote::probe`]), a store
//! subcommand ([`kunlun_quote::store::cli`], [`kunlun_quote::store::refetch`], whose progress
//! lines go to stderr), or an instrument master subcommand
//! ([`kunlun_quote::markets::cna::instruments::cli`]).

use kunlun_common::graceful_shutdown::wait_for_shutdown_signal;
use kunlun_common::logging::init_logging;
use kunlun_quote::app::bootstrap::{load_config, parse_args, CliCommand, InstrumentsAction, USAGE};
use kunlun_quote::app::QuoteError;
use kunlun_quote::config::QuoteConfig;
use kunlun_quote::core::clock::Clock;
use kunlun_quote::markets::cna::instruments::cli as instruments;
use kunlun_quote::store::{cli, refetch};
use tracing::{error, info};

#[tokio::main]
async fn main() {
    let code = real_main().await;
    std::process::exit(code);
}

/// What to do once the configuration is loaded.
enum Action {
    Run,
    Probe(Option<String>),
    Store(CliCommand),
}

async fn real_main() -> i32 {
    let (config_path, action) = match parse_args(std::env::args().skip(1)) {
        Ok(CliCommand::Run { config }) => (config, Action::Run),
        Ok(CliCommand::Probe { config, symbol }) => (config, Action::Probe(symbol)),
        Ok(CliCommand::Help) => {
            print!("{USAGE}");
            return 0;
        }
        Ok(CliCommand::Version) => {
            println!(
                "kunlun-quote {} (build {})",
                env!("CARGO_PKG_VERSION"),
                env!("KUNLUN_BUILD_DATE")
            );
            return 0;
        }
        Ok(cmd) => {
            let config = cmd.config().map(std::path::Path::to_path_buf).unwrap_or_default();
            (config, Action::Store(cmd))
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
            eprintln!("kunlun-quote: {e}");
            return 2;
        }
    };
    let cfg = match load_config(&config_path) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("kunlun-quote: {e}");
            return e.exit_code();
        }
    };
    match action {
        Action::Run => {}
        Action::Probe(symbol) => {
            return match kunlun_quote::probe::probe(&cfg, symbol.as_deref(), &Clock::system()).await {
                Ok(report) => {
                    for line in &report.lines {
                        println!("{line}");
                    }
                    if report.ok {
                        0
                    } else {
                        5
                    }
                }
                Err(e) => {
                    eprintln!("kunlun-quote: {e}");
                    e.exit_code()
                }
            };
        }
        Action::Store(cmd) => {
            return run_store_command(&cfg, cmd).await;
        }
    }
    init_logging(&cfg.logging);
    info!(
        "quote.main: svc.start version={} build.at={} config=\"{}\"",
        env!("CARGO_PKG_VERSION"),
        env!("KUNLUN_BUILD_DATE"),
        config_path.display()
    );
    info!("quote.main: {}", env_file.log_fields());
    match kunlun_quote::app::run(cfg, wait_for_shutdown_signal()).await {
        Ok(report) => {
            info!(
                "quote.main: svc.stop tasks.stopped={} admin.stopped={} store.flushed={}",
                report.tasks_stopped, report.admin_stopped, report.store_flushed
            );
            0
        }
        Err(e) => {
            error!("quote.main: svc.failed err=\"{e}\"");
            e.exit_code()
        }
    }
}

/// Run a store subcommand and print its output; returns the exit code.
async fn run_store_command(cfg: &QuoteConfig, cmd: CliCommand) -> i32 {
    let outcome: Result<cli::Outcome, QuoteError> = match cmd {
        CliCommand::SubsList { subscriber, .. } => cli::subs_list(cfg, subscriber.as_deref()).await,
        CliCommand::SubsRemove { subscriber, symbol, .. } => cli::subs_remove(cfg, &subscriber, symbol).await,
        CliCommand::DbCheck { .. } => Ok(cli::db_check(cfg).await),
        CliCommand::DbCopy { from, .. } => cli::db_copy(cfg, from.as_deref()).await,
        CliCommand::BarsReset { symbol, yes, .. } => cli::bars_reset(cfg, symbol.as_deref(), yes).await,
        CliCommand::BarsRefetch { args, .. } => {
            refetch::bars_refetch(cfg, &args, &Clock::system(), &|line| eprintln!("{line}")).await
        }
        CliCommand::Instruments { action, .. } => match action {
            InstrumentsAction::Status => instruments::status(cfg).await,
            InstrumentsAction::Show { symbol, day } => instruments::show(cfg, &symbol, day).await,
            InstrumentsAction::Fetch { confirm, force } => instruments::fetch(cfg, confirm, force).await,
            InstrumentsAction::Industries => instruments::industries(cfg).await,
        },
        _ => Ok(cli::Outcome {
            lines: Vec::new(),
            code: 2,
        }),
    };
    match outcome {
        Ok(o) => {
            for line in &o.lines {
                println!("{line}");
            }
            o.code
        }
        Err(e) => {
            eprintln!("kunlun-quote: {e}");
            e.exit_code()
        }
    }
}
