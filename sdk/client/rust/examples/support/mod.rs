//! Connection settings shared by the examples.
//!
//! Each setting comes from a command-line option or, when the option is absent, from an
//! environment variable. The password is only read from the environment, so it never shows
//! up in the shell history or the process list.
//!
//! | option | variable | meaning |
//! |---|---|---|
//! | `--addr` | `KUNLUN_GATEWAY_ADDR` | gateway address, `host:port`; the host must be in the gateway certificate |
//! | `--backup-ports` | `KUNLUN_GATEWAY_BACKUP_PORTS` | backup ports of the gateway on the host of the address, comma-separated, tried in order while the address cannot be connected to; `none` for none (read with [`kunlun_client::parse_backup_ports`]; default `8889,8890`) |
//! | `--ca` | `KUNLUN_TLS_CA` | the gateway's CA certificate (`ca.pem`, from your operator) |
//! | `--account` | `KUNLUN_ACCOUNT` | account, for example `A0010000001` |
//! | | `KUNLUN_PASSWORD` | password |
//!
//! Options that are not connection settings (for example `--seconds 30`) are kept for the
//! example to read with [`Settings::option`].

// Each example uses a different subset of these helpers.
#![allow(dead_code)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use kunlun_client::{parse_backup_ports, Client, ClientBuilder, ClientError, Describe, FullAccount, Lang, TrustAnchor};

/// Connection settings plus the example's own options.
pub struct Settings {
    /// Gateway address, `host:port`
    pub addr: String,
    /// Backup ports of the gateway on the host of `addr`
    pub backup_ports: Vec<u16>,
    /// CA certificate file
    pub ca: PathBuf,
    /// Account
    pub account: FullAccount,
    /// Password
    pub password: String,
    options: HashMap<String, String>,
}

impl Settings {
    /// Reads the settings; prints the usage and exits with status 2 when one is missing or
    /// invalid. `extra_usage` describes the example's own options.
    pub fn from_env_or_exit(example: &str, extra_usage: &str) -> Settings {
        let mut options = HashMap::new();
        let mut args = std::env::args().skip(1);
        while let Some(arg) = args.next() {
            let Some(name) = arg.strip_prefix("--") else {
                usage_and_exit(example, extra_usage, &format!("unexpected argument {arg:?}"));
            };
            let Some(value) = args.next() else {
                usage_and_exit(example, extra_usage, &format!("--{name} needs a value"));
            };
            options.insert(name.to_string(), value);
        }
        let mut setting = |option: &str, var: &str| {
            options
                .remove(option)
                .or_else(|| std::env::var(var).ok())
                .filter(|v| !v.trim().is_empty())
        };
        let addr = setting("addr", "KUNLUN_GATEWAY_ADDR");
        let backup = setting("backup-ports", "KUNLUN_GATEWAY_BACKUP_PORTS");
        let ca = setting("ca", "KUNLUN_TLS_CA");
        let account = setting("account", "KUNLUN_ACCOUNT");
        let password = std::env::var("KUNLUN_PASSWORD").ok().filter(|v| !v.is_empty());

        let mut missing = Vec::new();
        for (value, name) in [
            (&addr, "--addr / KUNLUN_GATEWAY_ADDR"),
            (&ca, "--ca / KUNLUN_TLS_CA"),
            (&account, "--account / KUNLUN_ACCOUNT"),
            (&password, "KUNLUN_PASSWORD"),
        ] {
            if value.is_none() {
                missing.push(name);
            }
        }
        if !missing.is_empty() {
            usage_and_exit(example, extra_usage, &format!("missing: {}", missing.join(", ")));
        }
        let account = match account.unwrap_or_default().parse::<FullAccount>() {
            Ok(a) => a,
            Err(e) => usage_and_exit(example, extra_usage, &format!("invalid account: {e}")),
        };
        let (backup_ports, notes) = parse_backup_ports(backup.as_deref());
        for note in notes {
            eprintln!("warning: --backup-ports / KUNLUN_GATEWAY_BACKUP_PORTS: {note}");
        }
        Settings {
            addr: addr.unwrap_or_default(),
            backup_ports,
            ca: PathBuf::from(ca.unwrap_or_default()),
            account,
            password: password.unwrap_or_default(),
            options,
        }
    }

    /// Client builder with the connection settings applied. Everything else keeps the SDK
    /// defaults: reconnect on, duplicates dropped, backfill on.
    pub fn builder(&self) -> ClientBuilder {
        Client::builder(&self.addr)
            .backup_ports(self.backup_ports.iter().copied())
            .trust(TrustAnchor::CaPemFile(self.ca.clone()))
            .account(self.account)
            .password(&self.password)
    }

    /// Value of `--name <value>`.
    pub fn option(&self, name: &str) -> Option<&str> {
        self.options.get(name).map(String::as_str)
    }

    /// `--name <value>` parsed as a number, or `default` when absent; exits on a bad value.
    pub fn number(&self, name: &str, default: u64) -> u64 {
        match self.option(name) {
            None => default,
            Some(v) => v.parse().unwrap_or_else(|_| {
                eprintln!("--{name} must be a whole number, got {v:?}");
                std::process::exit(2)
            }),
        }
    }

    /// `--seconds <n>` as a duration, or `default_secs` when absent.
    pub fn run_time(&self, default_secs: u64) -> Duration {
        Duration::from_secs(self.number("seconds", default_secs))
    }
}

fn usage_and_exit(example: &str, extra_usage: &str, problem: &str) -> ! {
    eprintln!("{problem}\n");
    eprintln!("usage: cargo run -p kunlun-client --example {example} -- [options]\n");
    eprintln!("connection settings (option, or environment variable when the option is absent):");
    eprintln!("  --addr <host:port>      KUNLUN_GATEWAY_ADDR      gateway address, e.g. 127.0.0.1:8888");
    eprintln!("  --backup-ports <list>   KUNLUN_GATEWAY_BACKUP_PORTS");
    eprintln!(
        "                                                   backup ports of the gateway, e.g. 8889,8890 (the default);"
    );
    eprintln!("                                                   none for no backup port");
    eprintln!("  --ca <file>             KUNLUN_TLS_CA            gateway CA certificate (ca.pem from your operator)");
    eprintln!("  --account <account>     KUNLUN_ACCOUNT           account, e.g. A0010000001");
    eprintln!("                          KUNLUN_PASSWORD          password (environment only)");
    if !extra_usage.is_empty() {
        eprintln!("\noptions of this example:\n{extra_usage}");
    }
    std::process::exit(2)
}

/// Prints an SDK error with its English description and whether retrying can help.
pub fn print_error(context: &str, e: &ClientError) {
    eprintln!("{context}: {e}");
    eprintln!("  meaning:   {}", e.describe(Lang::En));
    if let Some(code) = e.reject_code() {
        eprintln!("  code:      {} ({})", code.as_u16(), code.slug());
    }
    eprintln!("  retryable: {}", e.is_retryable());
}
