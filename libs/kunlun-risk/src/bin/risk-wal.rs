//! `risk-wal`: inspect, dump and truncate the write-ahead logs of a risk engine directory
//! (`{data_dir}/risk/shard-{n}`). Exit code 0 when all is well, 1 when a problem was found or an
//! operation failed, 2 for a usage error.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};

use kunlun_risk::tool;

#[derive(Parser)]
#[command(name = "risk-wal", about = "Inspect, dump and truncate kunlun risk engine logs")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Snapshot, log generations, LSN ranges, torn tails and damage of an engine directory.
    Inspect {
        /// Engine directory.
        dir: PathBuf,
    },
    /// Records as JSON lines (a log file, or every generation of an engine directory).
    Dump {
        /// Log file or engine directory.
        path: PathBuf,
        /// First LSN to print.
        #[arg(long, default_value_t = 0)]
        from: u64,
    },
    /// Removes the records of a log file from an LSN on. Stop the account service first.
    Truncate {
        /// Log file.
        file: PathBuf,
        /// First LSN to remove.
        #[arg(long)]
        at: u64,
        /// Really truncate (otherwise only show what would be removed).
        #[arg(long)]
        yes: bool,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match cli.command {
        Command::Inspect { dir } => match tool::inspect(&dir) {
            Ok(report) => {
                print!("{}", report.render());
                if report.has_problems() {
                    ExitCode::from(1)
                } else {
                    ExitCode::SUCCESS
                }
            }
            Err(e) => {
                eprintln!("risk-wal: {}: {e}", dir.display());
                ExitCode::from(1)
            }
        },
        Command::Dump { path, from } => match tool::dump(&path, from) {
            Ok(lines) => {
                for l in lines {
                    println!("{l}");
                }
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("risk-wal: {e}");
                ExitCode::from(1)
            }
        },
        Command::Truncate { file, at, yes } => match tool::truncate(&file, at, yes) {
            Ok(msg) => {
                println!("{msg}");
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("risk-wal: {e}");
                ExitCode::from(1)
            }
        },
    }
}
