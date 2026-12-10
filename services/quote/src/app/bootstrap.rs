//! Command-line arguments and configuration loading.
//!
//! ```text
//! kunlun-quote [--config <path>]                                run the service
//! kunlun-quote --probe-only [--symbol <code>] [--config <path>]  one request to each source of the chain, then exit
//! kunlun-quote subs list [--subscriber <name>] [--config <path>]
//! kunlun-quote subs remove --subscriber <name> [--symbol <code>] [--market cna|fx] [--config <path>]
//! kunlun-quote db-check [--config <path>]
//! kunlun-quote db-copy [--from <sqlite file>] [--config <path>]
//! kunlun-quote bars-reset [--symbol <code>] --yes [--config <path>]
//! kunlun-quote bars-refetch [--source tencent|eastmoney|sina|sse] [--from YYYYMMDD] [--to YYYYMMDD]
//!                           [--bars <n>] [--symbol <code>[,<code>...]]
//!                           [--replace <source>[,<source>...]|all] [--dry-run | --yes] [--config <path>]
//! kunlun-quote instruments status [--config <path>]
//! kunlun-quote instruments show <code> [--day YYYYMMDD] [--config <path>]
//! kunlun-quote instruments fetch [--phase preopen|confirm] [--force] [--config <path>]
//! kunlun-quote instruments industries [--config <path>]
//! ```
//!
//! The store subcommands (see [`crate::store::cli`] and, for `bars-refetch`,
//! [`crate::store::refetch`]) read the same `[database]` settings as the service and work while
//! it is stopped; so do the instrument master's (see
//! [`crate::markets::cna::instruments::cli`]), whose `fetch` goes through the running service
//! when there is one.
//!
//! Without `--config`, read `{KUNLUN_CONFIG_DIR}/quote/quote.toml`, defaulting to
//! `./configs/dev/quote/quote.toml` when the environment variable is unset.

use std::path::{Path, PathBuf};

use crate::app::error::QuoteError;
use crate::config::QuoteConfig;
use crate::store::refetch::{parse_bars, parse_day_arg, parse_source, parse_symbols, RefetchArgs, Replace};

/// Parsed command-line action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliCommand {
    /// Start the service.
    Run {
        /// Configuration file path.
        config: PathBuf,
    },
    /// Send one request to each source of the configured chain, print the outcomes and exit.
    Probe {
        /// Configuration file path.
        config: PathBuf,
        /// Symbol to ask for; the first watchlist or instrument-file symbol when absent.
        symbol: Option<String>,
    },
    /// List the stored subscriptions.
    SubsList {
        /// Configuration file path.
        config: PathBuf,
        /// Only this subscriber.
        subscriber: Option<String>,
    },
    /// Remove stored subscriptions of a subscriber.
    SubsRemove {
        /// Configuration file path.
        config: PathBuf,
        /// Subscriber.
        subscriber: String,
        /// Only this symbol (of `market`).
        symbol: Option<(u8, String)>,
    },
    /// Check the store's database and print a report.
    DbCheck {
        /// Configuration file path.
        config: PathBuf,
    },
    /// Copy a local SQLite store into MySQL.
    DbCopy {
        /// Configuration file path.
        config: PathBuf,
        /// SQLite file to copy; `[database] sqlite_path` when absent.
        from: Option<PathBuf>,
    },
    /// Delete the stored bars (of one symbol, or all) so that the next start fetches the history
    /// again; without `yes` only count them.
    BarsReset {
        /// Configuration file path.
        config: PathBuf,
        /// Only this symbol.
        symbol: Option<String>,
        /// Whether to delete (`--yes`).
        yes: bool,
    },
    /// Fetch the bars of past days again from one source and rewrite the stored bars other
    /// sources gave; without `--dry-run` or `--yes` only list the symbols.
    BarsRefetch {
        /// Configuration file path.
        config: PathBuf,
        /// The arguments.
        args: RefetchArgs,
    },
    /// The instrument master.
    Instruments {
        /// Configuration file path.
        config: PathBuf,
        /// What to do.
        action: InstrumentsAction,
    },
    /// Print help.
    Help,
    /// Print version.
    Version,
}

/// `instruments` subcommands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstrumentsAction {
    /// The stored days.
    Status,
    /// One row.
    Show {
        /// Code.
        symbol: String,
        /// Day (`YYYYMMDD`); the newest ready day when absent.
        day: Option<u32>,
    },
    /// Fetch now.
    Fetch {
        /// The confirmation (`--phase confirm`).
        confirm: bool,
        /// Also on a day that does not trade (`--force`).
        force: bool,
    },
    /// Read the industries now.
    Industries,
}

impl CliCommand {
    /// Configuration file path of the command; `None` for help and version.
    pub fn config(&self) -> Option<&Path> {
        match self {
            CliCommand::Run { config }
            | CliCommand::Probe { config, .. }
            | CliCommand::SubsList { config, .. }
            | CliCommand::SubsRemove { config, .. }
            | CliCommand::DbCheck { config }
            | CliCommand::DbCopy { config, .. }
            | CliCommand::BarsReset { config, .. }
            | CliCommand::BarsRefetch { config, .. }
            | CliCommand::Instruments { config, .. } => Some(config),
            CliCommand::Help | CliCommand::Version => None,
        }
    }
}

/// Help text.
pub const USAGE: &str =
    "kunlun-quote: Kunlun quote service\n\nUsage: kunlun-quote [--config <path>]\n       kunlun-quote --probe-only [--symbol <code>] [--config <path>]\n       kunlun-quote subs list [--subscriber <name>] [--config <path>]\n       kunlun-quote subs remove --subscriber <name> [--symbol <code>] [--market cna|fx] [--config <path>]\n       kunlun-quote db-check [--config <path>]\n       kunlun-quote db-copy [--from <sqlite file>] [--config <path>]\n       kunlun-quote bars-reset [--symbol <code>] --yes [--config <path>]\n       kunlun-quote bars-refetch [--source tencent|eastmoney|sina|sse] [--from YYYYMMDD] [--to YYYYMMDD] [--bars <n>] [--symbol <code>[,<code>...]] [--replace <source>[,<source>...]|all] [--dry-run | --yes] [--config <path>]\n       kunlun-quote instruments status [--config <path>]\n       kunlun-quote instruments show <code> [--day YYYYMMDD] [--config <path>]\n       kunlun-quote instruments fetch [--phase preopen|confirm] [--force] [--config <path>]\n       kunlun-quote instruments industries [--config <path>]\n\n  --config <path>      Configuration file path (default: {KUNLUN_CONFIG_DIR}/quote/quote.toml, or ./configs/dev/quote/quote.toml when unset)\n  --probe-only         Send one request to every data source of the chain (the primary, then each fallback in rank order); print the outcomes and latencies, and exit (0 when bars came back from every source)\n  --symbol <code>      Symbol of --probe-only (default: the first watchlist symbol, else the first A-share instrument, else 600519), or the one symbol of subs remove or bars-reset, or the symbols of bars-refetch (repeatable, or a comma list)\n  subs list           Print the stored subscriptions and each subscriber's last session (also while the service is stopped)\n  subs remove          Remove stored subscriptions of --subscriber (all, or --symbol of --market, default cna); a running service keeps them until its next start\n  db-check             Connect to the store once, print its settings, migration status and buffer, and exit (0 when the service could run against it, 6 otherwise)\n  db-copy              Copy the local SQLite store (--from, default [database] sqlite_path) into the MySQL database of [database]; repeatable\n  bars-reset           With the service stopped: delete the stored bars (all, or --symbol) so that the next start fetches the history again from the source in use; without --yes only counts them (exit 2)\n  bars-refetch         With the service stopped: fetch the bars of past trading days again from --source (default: the primary source of [markets.cna.source] when it is an HTTP source, else --source is required) and rewrite the stored bars of the --replace sources (default sina, or every other source for sse; all = every other source but sse); without --dry-run or --yes only lists the symbols (exit 2); exit 5 when a symbol's request failed\n  --source <kind>      Source of bars-refetch: tencent, eastmoney, sina, or sse (the SSE's own bars, Shanghai-listed symbols only; the others are skipped as not served)\n  --from, --to         First and last trading day (YYYYMMDD) of bars-refetch (default: the oldest day the source sends whole, the newest day complete by its clock); --from of db-copy is a file\n  --bars <n>           Bars one bars-refetch request asks for, at most what the source serves (default: enough for --from plus a day, else 800)\n  --replace <sources>  Sources whose stored bars bars-refetch rewrites: a comma list, or all\n  --dry-run            Compare and report (with the largest price differences), write nothing\n  --yes                Confirm bars-reset or bars-refetch\n  instruments status   Print the stored days of the instrument master (status, revision, phase, rows per board, source, errors)\n  instruments show     Print one row of the instrument master (--day, default the newest ready day)\n  instruments fetch    Fetch the instrument master now: through the running service (which also tells its subscribers), else in this process; --phase confirm takes the primary source's values, --force also fetches on a day that does not trade\n  instruments industries  Read the industries of the shares now through the running service, which puts them into the newest ready day (some minutes)\n  -h, --help           Show help\n  -V, --version        Show version\n";

/// Parse command-line arguments excluding the program name.
pub fn parse_args<I, S>(args: I) -> Result<CliCommand, String>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let mut config: Option<PathBuf> = None;
    let mut probe = false;
    let mut symbols: Vec<String> = Vec::new();
    let mut subscriber: Option<String> = None;
    let mut market: Option<String> = None;
    let mut from: Option<String> = None;
    let mut to: Option<String> = None;
    let mut source: Option<String> = None;
    let mut replace: Option<String> = None;
    let mut bars: Option<String> = None;
    let mut dry_run = false;
    let mut yes = false;
    let mut force = false;
    let mut phase: Option<String> = None;
    let mut day: Option<String> = None;
    let mut words: Vec<String> = Vec::new();
    let mut it = args.into_iter().map(Into::into);
    while let Some(arg) = it.next() {
        let (flag, inline) = match arg.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f.to_string(), Some(v.to_string())),
            _ => (arg.clone(), None),
        };
        let mut value = |what: &str| -> Result<String, String> {
            match &inline {
                Some(v) => Ok(v.clone()),
                None => it.next().ok_or_else(|| format!("{flag} requires {what}")),
            }
        };
        match flag.as_str() {
            "-h" | "--help" => {
                return Ok(CliCommand::Help);
            }
            "-V" | "--version" => {
                return Ok(CliCommand::Version);
            }
            "--config" | "-c" => config = Some(PathBuf::from(value("a path")?)),
            "--probe-only" => probe = true,
            "--symbol" => symbols.push(value("a symbol")?),
            "--subscriber" => subscriber = Some(value("a name")?),
            "--market" => market = Some(value("a market")?),
            "--from" => from = Some(value("a path or a day")?),
            "--to" => to = Some(value("a day")?),
            "--source" => source = Some(value("a source")?),
            "--replace" => replace = Some(value("source names or all")?),
            "--bars" => bars = Some(value("a number of bars")?),
            "--dry-run" if inline.is_none() => dry_run = true,
            "--yes" if inline.is_none() => yes = true,
            "--force" if inline.is_none() => force = true,
            "--phase" => phase = Some(value("preopen or confirm")?),
            "--day" => day = Some(value("a day")?),
            other if !other.starts_with('-') && inline.is_none() => words.push(other.to_string()),
            other => {
                return Err(format!("unrecognized argument: {other}"));
            }
        }
    }
    let config = config.unwrap_or_else(|| kunlun_common::config::service_config_path("quote"));
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let symbol = symbols.last().cloned();
    let only = |allowed: &[&str]| -> Result<(), String> {
        for (name, set) in [
            ("--symbol", !symbols.is_empty()),
            ("--symbol (more than once)", symbols.len() > 1),
            ("--subscriber", subscriber.is_some()),
            ("--market", market.is_some()),
            ("--from", from.is_some()),
            ("--to", to.is_some()),
            ("--source", source.is_some()),
            ("--replace", replace.is_some()),
            ("--bars", bars.is_some()),
            ("--dry-run", dry_run),
            ("--yes", yes),
            ("--force", force),
            ("--phase", phase.is_some()),
            ("--day", day.is_some()),
        ] {
            if set && !allowed.contains(&name) {
                return Err(format!("{name} is not accepted here"));
            }
        }
        Ok(())
    };
    match (probe, words.as_slice()) {
        (true, []) => {
            only(&["--symbol"])?;
            Ok(CliCommand::Probe { config, symbol })
        }
        (false, []) => {
            if symbol.is_some() {
                return Err(
                    "--symbol is only accepted with --probe-only, subs remove, bars-reset or bars-refetch".into(),
                );
            }
            only(&[])?;
            Ok(CliCommand::Run { config })
        }
        (false, ["subs", "list"]) => {
            only(&["--subscriber"])?;
            Ok(CliCommand::SubsList { config, subscriber })
        }
        (false, ["subs", "remove"]) => {
            only(&["--subscriber", "--symbol", "--market"])?;
            let subscriber = subscriber.ok_or("subs remove requires --subscriber")?;
            let market = match market.as_deref() {
                None => kunlun_common::market::Market::CnA,
                Some(m) => kunlun_common::market::Market::parse(m)
                    .ok_or_else(|| format!("--market {m:?} must be cna or fx"))?,
            };
            if symbol.is_none() && market != kunlun_common::market::Market::CnA {
                return Err("--market is only accepted with --symbol".into());
            }
            Ok(CliCommand::SubsRemove {
                config,
                subscriber,
                symbol: symbol.map(|s| (market.as_u8(), s)),
            })
        }
        (false, ["db-check"]) => {
            only(&[])?;
            Ok(CliCommand::DbCheck { config })
        }
        (false, ["db-copy"]) => {
            only(&["--from"])?;
            Ok(CliCommand::DbCopy {
                config,
                from: from.map(PathBuf::from),
            })
        }
        (false, ["bars-reset"]) => {
            only(&["--symbol", "--yes"])?;
            Ok(CliCommand::BarsReset { config, symbol, yes })
        }
        (false, ["bars-refetch"]) => {
            only(&[
                "--symbol",
                "--symbol (more than once)",
                "--from",
                "--to",
                "--source",
                "--replace",
                "--bars",
                "--dry-run",
                "--yes",
            ])?;
            let args = RefetchArgs {
                source: source.as_deref().map(parse_source).transpose()?,
                from: from.as_deref().map(|s| parse_day_arg("--from", s)).transpose()?,
                to: to.as_deref().map(|s| parse_day_arg("--to", s)).transpose()?,
                bars: bars.as_deref().map(parse_bars).transpose()?,
                symbols: parse_symbols(&symbols),
                replace: replace.as_deref().map(Replace::parse).transpose()?,
                dry_run,
                yes,
            };
            args.check()?;
            Ok(CliCommand::BarsRefetch { config, args })
        }
        (false, ["instruments", "status"]) => {
            only(&[])?;
            Ok(CliCommand::Instruments {
                config,
                action: InstrumentsAction::Status,
            })
        }
        (false, ["instruments", "show", code]) => {
            only(&["--day"])?;
            let day = day
                .as_deref()
                .map(crate::markets::cna::instruments::cli::parse_day)
                .transpose()?;
            Ok(CliCommand::Instruments {
                config,
                action: InstrumentsAction::Show {
                    symbol: (*code).to_string(),
                    day,
                },
            })
        }
        (false, ["instruments", "fetch"]) => {
            only(&["--phase", "--force"])?;
            let confirm = match phase.as_deref() {
                None | Some("preopen") => false,
                Some("confirm") => true,
                Some(p) => {
                    return Err(format!("--phase {p:?} must be preopen or confirm"));
                }
            };
            Ok(CliCommand::Instruments {
                config,
                action: InstrumentsAction::Fetch { confirm, force },
            })
        }
        (false, ["instruments", "industries"]) => {
            only(&[])?;
            Ok(CliCommand::Instruments {
                config,
                action: InstrumentsAction::Industries,
            })
        }
        (_, words) => Err(format!("unrecognized command: {}", words.join(" "))),
    }
}

/// Read and validate the configuration file.
///
/// Relative file paths inside it resolve against the directory of `path`.
pub fn load_config(path: &Path) -> Result<QuoteConfig, QuoteError> {
    let mut cfg: QuoteConfig = kunlun_common::config::load_toml(path)?;
    cfg.validate()
        .map_err(|e| QuoteError::Config(format!("{}: {e}", path.display())))?;
    cfg.base_dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
    Ok(cfg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_config_flag_forms() {
        assert_eq!(
            parse_args(["--config", "a.toml"]).unwrap(),
            CliCommand::Run {
                config: PathBuf::from("a.toml")
            }
        );
        assert_eq!(
            parse_args(["--config=b.toml"]).unwrap(),
            CliCommand::Run {
                config: PathBuf::from("b.toml")
            }
        );
        assert_eq!(
            parse_args(["-c", "c.toml"]).unwrap(),
            CliCommand::Run {
                config: PathBuf::from("c.toml")
            }
        );
        assert_eq!(parse_args(["--help"]).unwrap(), CliCommand::Help);
        assert_eq!(parse_args(["-V"]).unwrap(), CliCommand::Version);
        assert!(parse_args(["--config"]).is_err());
        assert!(parse_args(["run"]).is_err());
        assert_eq!(
            parse_args(["--probe-only", "--symbol", "000001", "-c", "q.toml"]).unwrap(),
            CliCommand::Probe {
                config: PathBuf::from("q.toml"),
                symbol: Some("000001".into())
            }
        );
        assert!(matches!(
            parse_args(["--probe-only"]).unwrap(),
            CliCommand::Probe { symbol: None, .. }
        ));
        assert!(matches!(
            parse_args(["--symbol=600519", "--probe-only"]).unwrap(),
            CliCommand::Probe { symbol: Some(_), .. }
        ));
        assert!(parse_args(["--symbol", "600519"]).is_err(), "only with --probe-only");
        assert!(parse_args(["--probe-only", "--symbol"]).is_err());
    }

    #[test]
    fn parses_store_subcommands() {
        assert_eq!(
            parse_args(["subs", "list", "-c", "q.toml"]).unwrap(),
            CliCommand::SubsList {
                config: PathBuf::from("q.toml"),
                subscriber: None
            }
        );
        assert_eq!(
            parse_args(["subs", "list", "--subscriber=gateway", "-c", "q.toml"]).unwrap(),
            CliCommand::SubsList {
                config: PathBuf::from("q.toml"),
                subscriber: Some("gateway".into())
            }
        );
        assert_eq!(
            parse_args([
                "subs",
                "remove",
                "--subscriber",
                "position",
                "--symbol",
                "600519",
                "-c",
                "q.toml"
            ])
            .unwrap(),
            CliCommand::SubsRemove {
                config: PathBuf::from("q.toml"),
                subscriber: "position".into(),
                symbol: Some((2, "600519".into()))
            }
        );
        assert_eq!(
            parse_args(["subs", "remove", "--subscriber", "old", "-c", "q.toml"]).unwrap(),
            CliCommand::SubsRemove {
                config: PathBuf::from("q.toml"),
                subscriber: "old".into(),
                symbol: None
            }
        );
        assert!(matches!(
            parse_args([
                "subs",
                "remove",
                "--subscriber",
                "x",
                "--symbol",
                "EURUSD",
                "--market",
                "fx"
            ])
            .unwrap(),
            CliCommand::SubsRemove {
                symbol: Some((1, _)),
                ..
            }
        ));
        assert!(parse_args(["subs", "remove"]).is_err(), "--subscriber is required");
        assert!(parse_args([
            "subs",
            "remove",
            "--subscriber",
            "x",
            "--market",
            "nyse",
            "--symbol",
            "1"
        ])
        .is_err());
        assert!(parse_args(["subs", "list", "--from", "x"]).is_err());
        assert!(parse_args(["subs"]).is_err());
        assert!(matches!(parse_args(["db-check"]).unwrap(), CliCommand::DbCheck { .. }));
        assert_eq!(
            parse_args(["db-copy", "--from", "old.sqlite3", "-c", "q.toml"]).unwrap(),
            CliCommand::DbCopy {
                config: PathBuf::from("q.toml"),
                from: Some(PathBuf::from("old.sqlite3"))
            }
        );
        assert!(parse_args(["db-check", "--subscriber", "x"]).is_err());
        assert!(parse_args(["db-check", "db-copy"]).is_err());
        assert!(parse_args(["--probe-only", "db-check"]).is_err());
        assert_eq!(
            parse_args(["bars-reset", "--yes", "-c", "q.toml"]).unwrap(),
            CliCommand::BarsReset {
                config: PathBuf::from("q.toml"),
                symbol: None,
                yes: true
            }
        );
        assert_eq!(
            parse_args(["bars-reset", "--symbol", "600519", "-c", "q.toml"]).unwrap(),
            CliCommand::BarsReset {
                config: PathBuf::from("q.toml"),
                symbol: Some("600519".into()),
                yes: false
            }
        );
        assert!(parse_args(["bars-reset", "--subscriber", "x"]).is_err());
        assert!(parse_args(["bars-reset", "--yes=1"]).is_err());
        assert!(parse_args(["db-copy", "--yes"]).is_err(), "--yes belongs to bars-reset");
        assert!(parse_args(["--yes"]).is_err());
    }

    #[test]
    fn parses_bars_refetch() {
        use crate::config::SourceKind;
        let parse = |args: &[&str]| parse_args(args.iter().copied());
        assert_eq!(
            parse(&["bars-refetch", "--dry-run", "-c", "q.toml"]).unwrap(),
            CliCommand::BarsRefetch {
                config: PathBuf::from("q.toml"),
                args: RefetchArgs {
                    dry_run: true,
                    ..RefetchArgs::default()
                },
            }
        );
        let CliCommand::BarsRefetch { args, .. } = parse(&[
            "bars-refetch",
            "--source=eastmoney",
            "--from",
            "20261026",
            "--to=20261116",
            "--symbol",
            "600519,000001",
            "--symbol",
            "688981",
            "--replace",
            "sina,eastmoney",
            "--yes",
        ])
        .unwrap() else {
            panic!("expected bars-refetch");
        };
        assert_eq!(
            args,
            RefetchArgs {
                source: Some(SourceKind::Eastmoney),
                from: Some(20261026),
                to: Some(20261116),
                bars: None,
                symbols: vec!["600519".into(), "000001".into(), "688981".into()],
                replace: Some(Replace::Sources(vec!["sina".into(), "eastmoney".into()])),
                dry_run: false,
                yes: true,
            }
        );
        let CliCommand::BarsRefetch { args, .. } = parse(&["bars-refetch", "--replace", "all"]).unwrap() else {
            panic!("expected bars-refetch");
        };
        assert_eq!(
            (args.replace, args.dry_run, args.yes),
            (Some(Replace::All), false, false),
            "neither flag: the plan only"
        );
        // The exchange source with a depth; its default replace set is every other source.
        let CliCommand::BarsRefetch { args, .. } = parse(&[
            "bars-refetch",
            "--source",
            "sse",
            "--bars=2400",
            "--from",
            "20260601",
            "--dry-run",
        ])
        .unwrap() else {
            panic!("expected bars-refetch");
        };
        assert_eq!(
            (args.source, args.bars, args.from, args.replace.clone()),
            (Some(SourceKind::Sse), Some(2_400), Some(20260601), None)
        );
        assert_eq!(
            args.replace_set(SourceKind::Sse).label(),
            "tencent,eastmoney,sina,file,scripted"
        );
        for bad in [
            &["bars-refetch", "--dry-run", "--yes"][..],
            &["bars-refetch", "--source", "file"],
            &["bars-refetch", "--bars", "0"],
            &["bars-refetch", "--bars", "many"],
            &["bars-reset", "--bars", "10"],
            &["bars-refetch", "--from", "2026-10-26"],
            &["bars-refetch", "--from", "20261117", "--to", "20261116"],
            &["bars-refetch", "--symbol", "60051"],
            &["bars-refetch", "--replace", "qq"],
            &["bars-refetch", "--subscriber", "x"],
            &["bars-refetch", "--dry-run=1"],
            &["bars-reset", "--symbol", "600519", "--symbol", "000001"],
            &["bars-reset", "--dry-run"],
            &["db-copy", "--to", "20261116"],
            &["--probe-only", "--replace", "all"],
        ] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
        assert_eq!(
            parse(&["db-copy", "--from", "20261026"]).unwrap(),
            CliCommand::DbCopy {
                config: kunlun_common::config::service_config_path("quote"),
                from: Some(PathBuf::from("20261026"))
            },
            "a file for db-copy"
        );
        assert!(USAGE.contains(
            "bars-refetch [--source tencent|eastmoney|sina|sse] [--from YYYYMMDD] [--to YYYYMMDD] [--bars <n>]"
        ));
    }

    #[test]
    fn parses_instrument_subcommands() {
        let cfg = || PathBuf::from("q.toml");
        assert_eq!(
            parse_args(["instruments", "status", "-c", "q.toml"]).unwrap(),
            CliCommand::Instruments {
                config: cfg(),
                action: InstrumentsAction::Status
            }
        );
        assert_eq!(
            parse_args(["instruments", "show", "600519", "--day", "20261112", "-c", "q.toml"]).unwrap(),
            CliCommand::Instruments {
                config: cfg(),
                action: InstrumentsAction::Show {
                    symbol: "600519".into(),
                    day: Some(20261112)
                }
            }
        );
        assert_eq!(
            parse_args(["instruments", "show", "600519", "-c", "q.toml"]).unwrap(),
            CliCommand::Instruments {
                config: cfg(),
                action: InstrumentsAction::Show {
                    symbol: "600519".into(),
                    day: None
                }
            }
        );
        assert_eq!(
            parse_args(["instruments", "fetch", "-c", "q.toml"]).unwrap(),
            CliCommand::Instruments {
                config: cfg(),
                action: InstrumentsAction::Fetch {
                    confirm: false,
                    force: false
                }
            }
        );
        assert_eq!(
            parse_args(["instruments", "fetch", "--phase=confirm", "--force", "-c", "q.toml"]).unwrap(),
            CliCommand::Instruments {
                config: cfg(),
                action: InstrumentsAction::Fetch {
                    confirm: true,
                    force: true
                }
            }
        );
        assert_eq!(
            parse_args(["instruments", "industries", "-c", "q.toml"]).unwrap(),
            CliCommand::Instruments {
                config: cfg(),
                action: InstrumentsAction::Industries
            }
        );
        assert!(parse_args(["instruments", "industries", "--force"]).is_err());
        assert!(parse_args(["instruments", "fetch", "--phase", "noon"]).is_err());
        assert!(parse_args(["instruments", "show"]).is_err(), "a code is required");
        assert!(parse_args(["instruments", "show", "600519", "--day", "2026-11-12"]).is_err());
        assert!(parse_args(["instruments", "status", "--force"]).is_err());
        assert!(parse_args(["instruments", "fetch", "--day", "20261112"]).is_err());
        assert!(parse_args(["instruments"]).is_err());
        assert!(
            parse_args(["bars-reset", "--force"]).is_err(),
            "--force belongs to instruments fetch"
        );
        assert!(USAGE.contains("instruments fetch"));
    }

    #[test]
    fn default_path_follows_service_convention() {
        let CliCommand::Run { config } = parse_args(Vec::<String>::new()).unwrap() else {
            panic!("expected Run");
        };
        assert!(config.ends_with(Path::new("quote").join("quote.toml")));
    }

    /// The development and compose configurations load and validate offline: recorded bars,
    /// recorded instrument lists, the holiday file; they name no endpoint and their files exist.
    #[test]
    fn shipped_configs_load() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
        use crate::config::{BreakerConfig, SourceKind};
        for (file, dev) in [
            ("configs/dev/quote/quote.toml", true),
            ("deploy/compose/quote/quote.toml", false),
        ] {
            let raw = std::fs::read_to_string(root.join(file)).unwrap();
            assert!(!raw.contains("://"), "{file}: no endpoint in the shipped configuration");
            let cfg = load_config(&root.join(file)).unwrap_or_else(|e| panic!("{file}: {e}"));
            let src = &cfg.markets.cna.source;
            assert_eq!(
                src.kinds(),
                vec![SourceKind::File],
                "{file}: the recorded bars, no fallback"
            );
            assert!(src.follow_clock, "{file}");
            assert!(
                cfg.bars_dir().join("000001.json").is_file(),
                "{file}: the recorded bars next to the file"
            );
            assert_eq!(
                cfg.markets.cna.schedule.history_bars,
                crate::config::DEFAULT_HISTORY_BARS,
                "{file}"
            );
            for kind in [
                SourceKind::Tencent,
                SourceKind::Eastmoney,
                SourceKind::Sina,
                SourceKind::Sse,
            ] {
                assert_eq!(src.endpoint(kind), Some(("", "")), "{file}: no endpoint, no referer");
            }
            assert_eq!(src.user_agent, crate::config::DEFAULT_USER_AGENT, "{file}");
            // The after-close revision is off; the other keys are the defaults.
            let rv = &cfg.markets.cna.revise;
            assert!(!rv.enabled, "{file}");
            assert_eq!(*rv, crate::config::ReviseConfig::default(), "{file}");
            let b = &cfg.markets.cna.breaker;
            assert_eq!(*b, crate::config::SourceBreakers::default(), "{file}");
            assert_eq!(b.of(SourceKind::Eastmoney), BreakerConfig::default(), "{file}");
            assert_eq!(
                (cfg.listener.bind.as_str(), cfg.admin.bind.as_str()),
                ("0.0.0.0:9130", "127.0.0.1:9131"),
                "{file}"
            );
            assert_eq!(
                cfg.registry.subscribers,
                crate::config::RegistryConfig::default().subscribers,
                "{file}: the default allowlist"
            );
            assert_eq!(
                cfg.subscriber("account"),
                Some(&crate::config::SubscriberConfig {
                    max_symbols: 1,
                    tier: crate::config::DEFAULT_SUBSCRIBER_TIER
                }),
                "{file}: K30"
            );
            // The trading calendar and the admin queries are on; the calendar imports the holiday
            // file and serves it without crawling.
            let cal = &cfg.calendar;
            assert!(cal.enabled && !cal.crawl && !cal.crawls(), "{file}");
            assert_eq!(
                crate::config::CalendarConfig {
                    enabled: false,
                    crawl: true,
                    ..cal.clone()
                },
                crate::config::CalendarConfig::default(),
                "{file}: the other keys are the defaults"
            );
            assert_eq!(
                (cfg.admin_query.enabled, cfg.admin_query.clients.as_slice()),
                (true, ["system".to_string()].as_slice()),
                "{file}"
            );
            // Without .env entries the store is the local SQLite file and needs no password.
            assert_eq!(cfg.database.backend, kunlun_db::DbBackend::Sqlite, "{file}");
            assert_eq!(
                cfg.database.sqlite_path,
                Path::new("./data/quote/quote.sqlite3"),
                "{file}: the file kunlun-data's [bars] sqlite_file reads"
            );
            assert_eq!(cfg.database.migrations_table, "_quote_migrations", "{file}");
            assert!(cfg.database.buffer.enabled, "{file}");
            // The instrument master: the recorded lists of the four traded boards (no BSE), the
            // default schedule and limits; on in the development template, off on the compose
            // host (whose kunlun-data cannot read this store).
            use crate::config::{ExdivSourceKind, IndustrySourceKind, InstrumentSourceKind, InstrumentsConfig};
            let inst = &cfg.markets.cna.instruments;
            assert_eq!(
                inst.boards,
                kunlun_common::instrument::Board::DEFAULT.to_vec(),
                "{file}"
            );
            assert_eq!(
                (inst.source, inst.fallback, inst.exdiv, inst.industries, inst.min_rows),
                (
                    InstrumentSourceKind::File,
                    InstrumentSourceKind::None,
                    ExdivSourceKind::File,
                    IndustrySourceKind::File,
                    10
                ),
                "{file}"
            );
            for board in &inst.boards {
                assert!(
                    crate::markets::cna::instruments::file::clist_file(&cfg.instruments_dir(), *board).is_file(),
                    "{file}: {board}"
                );
            }
            assert!(
                cfg.instruments_dir()
                    .join(crate::markets::cna::instruments::file::INDUSTRIES_FILE)
                    .is_file(),
                "{file}"
            );
            assert_eq!(
                InstrumentsConfig {
                    enabled: false,
                    industries: IndustrySourceKind::None,
                    min_rows: 4_000,
                    ..inst.clone()
                },
                InstrumentsConfig::default(),
                "{file}: the other keys are the defaults"
            );
            assert_eq!(inst.enabled, dev, "{file}");
            if dev {
                assert!(cfg.instruments_path().unwrap().is_file(), "{file}");
                let mut cal = crate::markets::cna::calendar::CnaCalendar::new(&cfg.markets.cna.trading_weekdays);
                assert!(cal.load_holidays(&cfg.holidays_path().unwrap()).unwrap() > 0, "{file}");
            } else {
                // The compose file names the dev files the way the container mounts them.
                assert_eq!(
                    cfg.markets.cna.holidays_file,
                    Path::new("../../dev/quote/cna_holidays.txt")
                );
            }
        }
    }

    /// The example of the HTTP sources shows the structure only: it parses, every endpoint is a
    /// placeholder, and it does not validate until the placeholders are replaced.
    #[test]
    fn vendor_example_holds_placeholders_only() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
        let path = root.join("configs/examples/quote-cn-vendors.toml");
        let raw = std::fs::read_to_string(&path).unwrap();
        let cfg: QuoteConfig = toml::from_str(&raw).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let src = &cfg.markets.cna.source;
        let urls = [
            src.tencent.base_url.as_str(),
            src.eastmoney.base_url.as_str(),
            src.sina.base_url.as_str(),
            src.sse.base_url.as_str(),
            cfg.markets.cna.instruments.eastmoney.clist_url.as_str(),
            cfg.markets.cna.instruments.eastmoney.exdiv_url.as_str(),
            cfg.markets.cna.instruments.sina.node_url.as_str(),
            cfg.calendar.sse_list_url.as_str(),
            cfg.calendar.sse_base_url.as_str(),
            cfg.calendar.szse_month_url.as_str(),
        ];
        assert!(urls.iter().all(|u| u.starts_with('<') && u.contains('>')), "{urls:?}");
        assert!(
            !raw.contains("://")
                || raw
                    .lines()
                    .filter(|l| l.contains("://"))
                    .all(|l| l.contains("github.com/fatfingererr/kunlun")),
            "no endpoint in the example"
        );
        assert!(cfg.validate().is_err(), "the placeholders must be replaced");
        assert!(raw.contains("cn-vendor-sources"), "the example names the feature");
    }

    #[test]
    fn load_config_reports_missing_file_and_invalid_values() {
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(
            load_config(&dir.path().join("none.toml")),
            Err(QuoteError::Config(_))
        ));
        let p = dir.path().join("q.toml");
        std::fs::write(&p, "[markets.cna.schedule]\ncycle_s = 450\n").unwrap();
        let err = load_config(&p).unwrap_err();
        assert!(matches!(err, QuoteError::Config(_)));
        assert_eq!(err.exit_code(), 2);
        std::fs::write(&p, "[admin]\nbind = \"127.0.0.1:1\"\n").unwrap();
        let cfg = load_config(&p).unwrap();
        assert_eq!(cfg.admin.bind, "127.0.0.1:1");
        assert_eq!(cfg.base_dir, dir.path());
        assert_eq!(cfg.holidays_path(), Some(dir.path().join("cna_holidays.txt")));
    }
}
