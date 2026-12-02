//! Command-line arguments and configuration loading.
//!
//! ```text
//! kunlun-system [--config <path>]
//! kunlun-system emergency suspend <full_account> --reason <text> [--operator <name>] [--request-id <id>] [--admin <addr>]
//! kunlun-system emergency status  [--admin <addr>]
//! kunlun-system emergency inspect [--admin <addr>]
//! kunlun-system emergency repair --drop <seq> [--admin <addr>]
//! kunlun-system announce send --code <slug|number> [--param k=v]... [--text-zh <text>] [--text-en <text>]
//!                             [--severity info|warning|critical] [--audience clients|managers|all]
//!                             [--minutes <n> | --until <RFC3339>] [--start <RFC3339|HH:MM>]
//!                             [--daily HH:MM [--from YYYY-MM-DD] [--to YYYY-MM-DD] [--days all|weekdays]]
//!                             [--until-restart] [--operator <name>] [--request-id <id>] [--wait <seconds>] [--admin <addr>]
//! kunlun-system announce list [--all] [--admin <addr>]
//! kunlun-system announce show <id> [--admin <addr>]
//! kunlun-system announce end <id> | --code <slug> | --category <category> [--reason <text>] [--operator <name>] [--request-id <id>] [--admin <addr>]
//! kunlun-system announce catalog [--admin <addr>]
//! ```
//!
//! Without `--config`, read `{KUNLUN_CONFIG_DIR}/system/system.toml`, defaulting to
//! `./configs/dev/system/system.toml` when the environment variable is unset.
//!
//! The `emergency` commands talk to a running kunlun-system's administration interface
//! (`--admin`, default `127.0.0.1:7779`, loopback only, so they need a shell on its host) and
//! print the JSON answer. `suspend` suspends an account at once, also while kunlun-data is down
//! (the emergency journal); `status` shows the pending suspensions; `inspect` checks every
//! journal line; `repair --drop <seq>` drops the damaged line `inspect` shows with that `seq`
//! (or, when its JSON cannot be read, that line number) so a blocked store can resume.
//! `--operator` (default: the `USER` or `USERNAME` environment variable) names the person in
//! the audit trail.
//!
//! Exit codes of the `emergency` commands: 0 success, 1 refused (the answer says why), 2 usage
//! or connection error.
//!
//! The `announce` commands create, list and end system announcements the same way, on the host
//! only ([`crate::announce`]), and print the JSON answer. `send` without `--minutes` or `--until`
//! is an instant announcement (only the sessions online get it); `--start HH:MM` is the next such
//! local time; `--until-restart` ends it when kunlun-system starts again; `--wait` (default 3 s,
//! at most `[announcements] ack_wait_ms`) waits for kunlun-dispatch to acknowledge it.
//! `end --code` and `end --category` list the active announcements and end each one that
//! matches (none matching is a success).
//!
//! Exit codes of the `announce` commands: 0 success (created and acknowledged by a kunlun-dispatch,
//! or not for clients, or only scheduled, or a repeated request), 1 refused (the answer says why;
//! also a kunlun-system without these endpoints, which answers 404), 2 usage or connection error, 3
//! created but no kunlun-dispatch acknowledged it within `--wait`.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::announce::{CodeRef, CreateBody, EndBody};
use crate::config::SystemConfig;
use crate::error::SystemError;

/// Default administration interface.
pub const DEFAULT_ADMIN: &str = "127.0.0.1:7779";

/// One `emergency` command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EmergencyAction {
    /// Suspend an account.
    Suspend {
        /// Account.
        account: String,
        /// Why.
        reason: String,
        /// Who, for the audit trail.
        operator: String,
        /// Idempotency key.
        request_id: Option<String>,
    },
    /// Pending suspensions.
    Status,
    /// Every journal line.
    Inspect,
    /// Drop a damaged line.
    Repair {
        /// Its `seq` (or line number).
        drop: u64,
    },
}

/// Parsed command-line action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliCommand {
    /// Start the service.
    Run {
        /// Configuration file path.
        config: PathBuf,
    },
    /// An emergency command against a running kunlun-system.
    Emergency {
        /// Its administration interface.
        admin: String,
        /// What to do.
        action: EmergencyAction,
    },
    /// An announcement command against a running kunlun-system.
    Announce {
        /// Its administration interface.
        admin: String,
        /// What to do.
        action: AnnounceAction,
    },
    /// Print help.
    Help,
    /// Print version.
    Version,
}

/// Help text.
pub const USAGE: &str = "kunlun-system: Kunlun system coordination service

Usage: kunlun-system [--config <path>]
       kunlun-system emergency suspend <full_account> --reason <text> [--operator <name>] [--request-id <id>] [--admin <addr>]
       kunlun-system emergency status|inspect [--admin <addr>]
       kunlun-system emergency repair --drop <seq> [--admin <addr>]
       kunlun-system announce send --code <slug|number> [--param k=v]... [--text-zh <text>] [--text-en <text>]
                     [--severity info|warning|critical] [--audience clients|managers|all]
                     [--minutes <n> | --until <RFC3339>] [--start <RFC3339|HH:MM>]
                     [--daily HH:MM [--from YYYY-MM-DD] [--to YYYY-MM-DD] [--days all|weekdays]]
                     [--until-restart] [--operator <name>] [--request-id <id>] [--wait <seconds>] [--admin <addr>]
       kunlun-system announce list [--all] | show <id> | catalog [--admin <addr>]
       kunlun-system announce end <id> | --code <slug> | --category <category> [--reason <text>] [--operator <name>] [--admin <addr>]

  --config <path>  Configuration file path (default: {KUNLUN_CONFIG_DIR}/system/system.toml, or ./configs/dev/system/system.toml when unset)
  --admin <addr>   Administration interface of the running kunlun-system (default: 127.0.0.1:7779)
  -h, --help       Show help
  -V, --version    Show version

emergency suspend  suspend an active account at once, also while kunlun-data is down
emergency status   suspensions waiting for kunlun-data
emergency inspect  check every line of the emergency journal
emergency repair   drop the damaged journal line with this seq (as inspect shows it)
announce send      a system announcement to every client and manager-app session (no --minutes/--until: instant)
announce list      scheduled and active announcements (--all: also the ended and expired ones kept)
announce show      one announcement with its changes
announce end       end one announcement, or every active one of a code or a category
announce catalog   the announcement codes and their texts

announce exit codes: 0 done, 1 refused, 2 usage or connection error, 3 created but no dispatch acknowledged it
";

fn operator_default() -> String {
    std::env::var("USER")
        .or_else(|_| std::env::var("USERNAME"))
        .unwrap_or_default()
}

fn parse_emergency(mut it: impl Iterator<Item = String>) -> Result<CliCommand, String> {
    let what = it
        .next()
        .ok_or("emergency needs a command: suspend, status, inspect or repair")?;
    let mut admin = DEFAULT_ADMIN.to_string();
    let mut positional = Vec::new();
    let mut reason = None;
    let mut operator = None;
    let mut request_id = None;
    let mut drop = None;
    while let Some(arg) = it.next() {
        let mut value = |name: &str| it.next().ok_or_else(|| format!("{name} requires a value"));
        match arg.as_str() {
            "--admin" => admin = value("--admin")?,
            "--reason" => reason = Some(value("--reason")?),
            "--operator" => operator = Some(value("--operator")?),
            "--request-id" => request_id = Some(value("--request-id")?),
            "--drop" => {
                let v = value("--drop")?;
                drop = Some(v.parse::<u64>().map_err(|_| format!("--drop {v:?} is not a number"))?);
            }
            other if other.starts_with('-') => return Err(format!("unrecognized argument: {other}")),
            other => positional.push(other.to_string()),
        }
    }
    let action = match what.as_str() {
        "suspend" => {
            let [account] = positional.as_slice() else {
                return Err("emergency suspend needs exactly one account".into());
            };
            let reason = reason
                .filter(|r| !r.trim().is_empty())
                .ok_or("emergency suspend needs --reason <text>")?;
            EmergencyAction::Suspend {
                account: account.clone(),
                reason,
                operator: operator.unwrap_or_else(operator_default),
                request_id,
            }
        }
        "status" | "inspect" if positional.is_empty() => {
            if what == "status" {
                EmergencyAction::Status
            } else {
                EmergencyAction::Inspect
            }
        }
        "repair" if positional.is_empty() => EmergencyAction::Repair {
            drop: drop.ok_or("emergency repair needs --drop <seq>")?,
        },
        "status" | "inspect" | "repair" => return Err(format!("unexpected argument {:?}", positional[0])),
        other => return Err(format!("unknown emergency command {other:?}")),
    };
    Ok(CliCommand::Emergency { admin, action })
}

/// `announce send`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SendArgs {
    /// Code: slug, number or `A1001`.
    pub code: String,
    /// `--param k=v`, in order.
    pub params: Vec<(String, String)>,
    /// `--text-zh`.
    pub text_zh: Option<String>,
    /// `--text-en`.
    pub text_en: Option<String>,
    /// `--severity`.
    pub severity: Option<String>,
    /// `--audience`.
    pub audience: Option<String>,
    /// `--minutes`.
    pub minutes: Option<u32>,
    /// `--until` (RFC 3339).
    pub until: Option<String>,
    /// `--start` (RFC 3339 or `HH:MM`).
    pub start: Option<String>,
    /// `--daily HH:MM`.
    pub daily: Option<String>,
    /// `--from`.
    pub from: Option<String>,
    /// `--to`.
    pub to: Option<String>,
    /// `--days`.
    pub days: Option<String>,
    /// `--until-restart`.
    pub until_restart: bool,
    /// `--operator`.
    pub operator: String,
    /// `--request-id`.
    pub request_id: Option<String>,
    /// `--wait` in milliseconds.
    pub wait_ms: u64,
}

fn rfc3339_us(what: &str, s: &str) -> Result<i64, String> {
    chrono::DateTime::parse_from_rfc3339(s)
        .map(|t| t.timestamp_micros())
        .map_err(|_| format!("{what} {s:?} is not an RFC 3339 time such as 2026-11-18T16:00:00+08:00"))
}

impl SendArgs {
    /// The request body.
    pub fn body(&self) -> Result<CreateBody, String> {
        let mut params = std::collections::BTreeMap::new();
        for (k, v) in &self.params {
            if params.insert(k.clone(), v.clone()).is_some() {
                return Err(format!("--param {k} is given twice"));
            }
        }
        let schedule = match &self.daily {
            Some(at) => {
                if self.until.is_some() || self.start.is_some() {
                    return Err("--daily takes --minutes, --from, --to and --days, not --until or --start".into());
                }
                kunlun_common::announce::ScheduleRequest::Daily {
                    at: at.clone(),
                    minutes: self.minutes.unwrap_or(0),
                    from: self.from.clone(),
                    to: self.to.clone(),
                    days: self.days.clone(),
                }
            }
            None => {
                if self.from.is_some() || self.to.is_some() || self.days.is_some() {
                    return Err("--from, --to and --days go with --daily".into());
                }
                if self.minutes.is_some_and(|m| m > 0) && self.until.is_some() {
                    return Err("give --minutes or --until, not both".into());
                }
                let (start_us, start_local) = match &self.start {
                    None => (None, None),
                    Some(s) if s.len() == 5 && s.as_bytes()[2] == b':' => (None, Some(s.clone())),
                    Some(s) => (Some(rfc3339_us("--start", s)?), None),
                };
                let until_us = self.until.as_deref().map(|u| rfc3339_us("--until", u)).transpose()?;
                kunlun_common::announce::ScheduleRequest::Once {
                    start_us,
                    start_local,
                    minutes: self.minutes,
                    until_us,
                }
            }
        };
        Ok(CreateBody {
            code: CodeRef::Text(self.code.clone()),
            params,
            texts: kunlun_common::announce::Texts {
                zh_cn: self.text_zh.clone(),
                en: self.text_en.clone(),
            },
            severity: self.severity.clone(),
            audience: self.audience.clone(),
            schedule,
            until_restart: self.until_restart,
            operator: self.operator.clone(),
            request_id: self.request_id.clone(),
            wait_ms: Some(self.wait_ms),
        })
    }
}

/// What `announce end` ends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EndTarget {
    /// One announcement.
    Id(u64),
    /// Every active one of a code (slug or number).
    Code(String),
    /// Every active one of a category.
    Category(String),
}

/// One `announce` command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnnounceAction {
    /// Create.
    Send(Box<SendArgs>),
    /// Scheduled and active ones; every one kept with `all`.
    List {
        /// `--all`.
        all: bool,
    },
    /// One with its changes.
    Show {
        /// Number.
        id: u64,
    },
    /// End early.
    End {
        /// Which.
        target: EndTarget,
        /// `--reason`.
        reason: Option<String>,
        /// `--operator`.
        operator: String,
        /// `--request-id`.
        request_id: Option<String>,
    },
    /// The codes.
    Catalog,
}

/// Default `--wait` of `announce send`.
pub const DEFAULT_ANNOUNCE_WAIT_MS: u64 = 3_000;

fn parse_announce(mut it: impl Iterator<Item = String>) -> Result<CliCommand, String> {
    let what = it
        .next()
        .ok_or("announce needs a command: send, list, show, end or catalog")?;
    let mut admin = DEFAULT_ADMIN.to_string();
    let mut positional = Vec::new();
    let mut send = SendArgs {
        wait_ms: DEFAULT_ANNOUNCE_WAIT_MS,
        ..SendArgs::default()
    };
    let mut operator = None;
    let mut all = false;
    let mut reason = None;
    let mut end_code = None;
    let mut end_category = None;
    while let Some(arg) = it.next() {
        let mut value = |name: &str| it.next().ok_or_else(|| format!("{name} requires a value"));
        match arg.as_str() {
            "--admin" => admin = value("--admin")?,
            "--operator" => operator = Some(value("--operator")?),
            "--request-id" => send.request_id = Some(value("--request-id")?),
            "--all" => all = true,
            "--reason" => reason = Some(value("--reason")?),
            "--code" => {
                let v = value("--code")?;
                send.code = v.clone();
                end_code = Some(v);
            }
            "--category" => end_category = Some(value("--category")?),
            "--param" => {
                let v = value("--param")?;
                let (k, val) = v
                    .split_once('=')
                    .ok_or_else(|| format!("--param {v:?} is not name=value"))?;
                send.params.push((k.trim().to_string(), val.to_string()));
            }
            "--text-zh" => send.text_zh = Some(value("--text-zh")?),
            "--text-en" => send.text_en = Some(value("--text-en")?),
            "--severity" => send.severity = Some(value("--severity")?),
            "--audience" => send.audience = Some(value("--audience")?),
            "--minutes" => {
                let v = value("--minutes")?;
                send.minutes = Some(
                    v.parse::<u32>()
                        .map_err(|_| format!("--minutes {v:?} is not a number of minutes"))?,
                );
            }
            "--until" => send.until = Some(value("--until")?),
            "--start" => send.start = Some(value("--start")?),
            "--daily" => send.daily = Some(value("--daily")?),
            "--from" => send.from = Some(value("--from")?),
            "--to" => send.to = Some(value("--to")?),
            "--days" => send.days = Some(value("--days")?),
            "--until-restart" => send.until_restart = true,
            "--wait" => {
                let v = value("--wait")?;
                let secs = v
                    .parse::<f64>()
                    .ok()
                    .filter(|s| s.is_finite() && *s >= 0.0)
                    .ok_or_else(|| format!("--wait {v:?} is not a number of seconds"))?;
                send.wait_ms = (secs * 1_000.0).round().min(u64::MAX as f64) as u64;
            }
            other if other.starts_with('-') => return Err(format!("unrecognized argument: {other}")),
            other => positional.push(other.to_string()),
        }
    }
    let operator = operator.unwrap_or_else(operator_default);
    let action = match what.as_str() {
        "send" => {
            if !positional.is_empty() {
                return Err(format!("unexpected argument {:?}", positional[0]));
            }
            if send.code.trim().is_empty() {
                return Err("announce send needs --code <slug|number> (kunlun-system announce catalog)".into());
            }
            send.operator = operator;
            send.body()?;
            AnnounceAction::Send(Box::new(send))
        }
        "list" if positional.is_empty() => AnnounceAction::List { all },
        "show" => {
            let [id] = positional.as_slice() else {
                return Err("announce show needs exactly one announcement id".into());
            };
            AnnounceAction::Show {
                id: id.parse().map_err(|_| format!("{id:?} is not an announcement id"))?,
            }
        }
        "end" => {
            let target = match (positional.as_slice(), end_code, end_category) {
                ([id], None, None) => {
                    EndTarget::Id(id.parse().map_err(|_| format!("{id:?} is not an announcement id"))?)
                }
                ([], Some(c), None) => EndTarget::Code(c),
                ([], None, Some(c)) => EndTarget::Category(c),
                _ => return Err("announce end needs one of <id>, --code <slug> or --category <category>".into()),
            };
            AnnounceAction::End {
                target,
                reason,
                operator,
                request_id: send.request_id,
            }
        }
        "catalog" if positional.is_empty() => AnnounceAction::Catalog,
        "list" | "catalog" => return Err(format!("unexpected argument {:?}", positional[0])),
        other => return Err(format!("unknown announce command {other:?}")),
    };
    Ok(CliCommand::Announce { admin, action })
}

/// Parse command-line arguments excluding the program name.
pub fn parse_args<I, S>(args: I) -> Result<CliCommand, String>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let mut config: Option<PathBuf> = None;
    let mut it = args.into_iter().map(Into::into).peekable();
    if it.peek().map(String::as_str) == Some("emergency") {
        it.next();
        return parse_emergency(it);
    }
    if it.peek().map(String::as_str) == Some("announce") {
        it.next();
        return parse_announce(it);
    }
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                return Ok(CliCommand::Help);
            }
            "-V" | "--version" => {
                return Ok(CliCommand::Version);
            }
            "--config" | "-c" => {
                let v = it.next().ok_or_else(|| format!("{arg} requires a path"))?;
                config = Some(PathBuf::from(v));
            }
            other => {
                if let Some(v) = other.strip_prefix("--config=") {
                    config = Some(PathBuf::from(v));
                } else {
                    return Err(format!("unrecognized argument: {other}"));
                }
            }
        }
    }
    Ok(CliCommand::Run {
        config: config.unwrap_or_else(|| kunlun_common::config::service_config_path("system")),
    })
}

/// Read and validate the configuration file.
pub fn load_config(path: &Path) -> Result<SystemConfig, SystemError> {
    let cfg: SystemConfig = kunlun_common::config::load_toml(path)?;
    cfg.validate()
        .map_err(|e| SystemError::Config(format!("{}: {e}", path.display())))?;
    Ok(cfg)
}

/// One HTTP/1.0 request to the administration interface: status code and JSON body.
pub async fn admin_request(
    admin: &str,
    method: &str,
    path: &str,
    body: Option<&Value>,
) -> Result<(u16, Value), String> {
    let mut s = tokio::time::timeout(Duration::from_secs(5), tokio::net::TcpStream::connect(admin))
        .await
        .map_err(|_| format!("connecting to {admin} timed out"))?
        .map_err(|e| format!("cannot connect to kunlun-system's administration interface {admin}: {e}"))?;
    let payload = body.map(|b| b.to_string()).unwrap_or_default();
    let head = format!(
        "{method} {path} HTTP/1.0\r\nHost: {admin}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        payload.len()
    );
    s.write_all(head.as_bytes()).await.map_err(|e| e.to_string())?;
    s.write_all(payload.as_bytes()).await.map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    tokio::time::timeout(Duration::from_secs(30), s.read_to_end(&mut out))
        .await
        .map_err(|_| "no answer within 30 s".to_string())?
        .map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&out).to_string();
    let code = text
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse().ok())
        .ok_or_else(|| format!("not an HTTP answer: {text:.80}"))?;
    let body = text.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or_default();
    let json = serde_json::from_str(body).unwrap_or_else(|_| Value::String(body.to_string()));
    Ok((code, json))
}

/// Runs an `emergency` command; returns the process exit code.
pub async fn run_emergency(admin: &str, action: &EmergencyAction) -> i32 {
    let (method, path, body) = match action {
        EmergencyAction::Suspend {
            account,
            reason,
            operator,
            request_id,
        } => (
            "POST",
            "/admin/emergency/suspend",
            Some(json!({ "full_account": account, "reason": reason, "operator": operator, "request_id": request_id })),
        ),
        EmergencyAction::Status => ("GET", "/admin/emergency/status", None),
        EmergencyAction::Inspect => ("GET", "/admin/emergency/inspect", None),
        EmergencyAction::Repair { drop } => ("POST", "/admin/emergency/repair", Some(json!({ "drop": drop }))),
    };
    match admin_request(admin, method, path, body.as_ref()).await {
        Ok((code, v)) => {
            println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
            if code == 200 {
                0
            } else {
                1
            }
        }
        Err(e) => {
            eprintln!("kunlun-system emergency: {e}");
            2
        }
    }
}

/// Exit code of an `announce send` answer: 0 created and acknowledged by a kunlun-dispatch (or not
/// for clients, or only scheduled, or the original answer of a repeated request), 1 refused, 3
/// created without an acknowledgment.
pub fn send_exit_code(status: u16, answer: &Value) -> i32 {
    if status != 200 || answer.get("error").is_some() {
        return 1;
    }
    if answer["replayed"] == json!(true) {
        return 0;
    }
    let r = &answer["result"];
    match r.get("delivered") {
        None | Some(Value::Null) => 0,
        Some(_) if r["audience"] == json!("managers") => 0,
        Some(d) if d["dispatch"].as_array().is_some_and(|a| !a.is_empty()) => 0,
        Some(_) => 3,
    }
}

fn print_json(v: &Value) {
    println!("{}", serde_json::to_string_pretty(v).unwrap_or_default());
}

/// A request id for ending announcement `id` of a matching end: `<rid>-<id>`, cut to 36
/// characters.
fn derived_request_id(rid: &str, id: u64) -> String {
    let tail = format!("-{id}");
    let keep = kunlun_common::manager::check::MAX_REQUEST_ID_CHARS.saturating_sub(tail.len());
    format!("{}{tail}", rid.chars().take(keep).collect::<String>())
}

/// Runs an `announce` command; returns the process exit code.
pub async fn run_announce(admin: &str, action: &AnnounceAction) -> i32 {
    let call = |method: &'static str, path: String, body: Option<Value>| async move {
        admin_request(admin, method, &path, body.as_ref()).await
    };
    let fail = |e: String| {
        eprintln!("kunlun-system announce: {e}");
        2
    };
    match action {
        AnnounceAction::Send(args) => {
            let body = match args.body().map(|b| serde_json::to_value(b).unwrap_or_default()) {
                Ok(b) => b,
                Err(e) => return fail(e),
            };
            match call("POST", "/admin/announcements".into(), Some(body)).await {
                Ok((code, v)) => {
                    print_json(&v);
                    let exit = send_exit_code(code, &v);
                    if exit == 3 {
                        eprintln!(
                            "kunlun-system announce: created, but no kunlun-dispatch acknowledged it within the wait"
                        );
                    }
                    exit
                }
                Err(e) => fail(e),
            }
        }
        AnnounceAction::List { all } => match call(
            "GET",
            if *all {
                "/admin/announcements?all=1".into()
            } else {
                "/admin/announcements".into()
            },
            None,
        )
        .await
        {
            Ok((code, v)) => {
                print_json(&v);
                if code == 200 {
                    0
                } else {
                    1
                }
            }
            Err(e) => fail(e),
        },
        AnnounceAction::Show { id } => match call("GET", format!("/admin/announcements/{id}"), None).await {
            Ok((code, v)) => {
                print_json(&v);
                if code == 200 {
                    0
                } else {
                    1
                }
            }
            Err(e) => fail(e),
        },
        AnnounceAction::Catalog => match call("GET", "/admin/announcements/catalog".into(), None).await {
            Ok((code, v)) => {
                print_json(&v);
                if code == 200 {
                    0
                } else {
                    1
                }
            }
            Err(e) => fail(e),
        },
        AnnounceAction::End {
            target: EndTarget::Id(id),
            reason,
            operator,
            request_id,
        } => {
            let body = EndBody {
                reason: reason.clone(),
                operator: operator.clone(),
                request_id: request_id.clone(),
                wait_ms: Some(DEFAULT_ANNOUNCE_WAIT_MS),
            };
            match call(
                "POST",
                format!("/admin/announcements/{id}/end"),
                Some(serde_json::to_value(body).unwrap_or_default()),
            )
            .await
            {
                Ok((code, v)) => {
                    print_json(&v);
                    if code == 200 {
                        0
                    } else {
                        1
                    }
                }
                Err(e) => fail(e),
            }
        }
        AnnounceAction::End {
            target,
            reason,
            operator,
            request_id,
        } => {
            let (code, list) = match call("GET", "/admin/announcements".into(), None).await {
                Ok(x) => x,
                Err(e) => return fail(e),
            };
            if code != 200 {
                print_json(&list);
                return 1;
            }
            let matches = |item: &Value| {
                item["state"] == json!("active")
                    && match target {
                        EndTarget::Code(c) => {
                            item["slug"].as_str() == Some(c.as_str())
                                || item["code"]
                                    .as_u64()
                                    .is_some_and(|n| c.trim_start_matches(['A', 'a']) == n.to_string())
                        }
                        EndTarget::Category(c) => item["category"].as_str() == Some(c.as_str()),
                        EndTarget::Id(_) => false,
                    }
            };
            let ids: Vec<u64> = list["result"]["items"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter(|i| matches(i))
                        .filter_map(|i| i["id"].as_u64())
                        .collect()
                })
                .unwrap_or_default();
            let mut ended = Vec::new();
            let mut refused = Vec::new();
            for id in &ids {
                let rid = request_id.as_deref().map(|r| derived_request_id(r, *id));
                let body = EndBody {
                    reason: reason.clone(),
                    operator: operator.clone(),
                    request_id: rid,
                    wait_ms: Some(DEFAULT_ANNOUNCE_WAIT_MS),
                };
                match call(
                    "POST",
                    format!("/admin/announcements/{id}/end"),
                    Some(serde_json::to_value(body).unwrap_or_default()),
                )
                .await
                {
                    Ok((200, v)) => ended.push(v["result"].clone()),
                    // Ended or over in the meantime: nothing left to end.
                    Ok((409, v)) if v["error"]["reason"] == json!("already_ended") => {
                        ended.push(json!({ "id": id, "state": "ended" }))
                    }
                    Ok((_, v)) => refused.push(json!({ "id": id, "answer": v })),
                    Err(e) => return fail(e),
                }
            }
            print_json(&json!({ "matched": ids, "ended": ended, "refused": refused }));
            if refused.is_empty() {
                0
            } else {
                1
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_flags() {
        assert_eq!(
            parse_args(["--config", "s.toml"]).unwrap(),
            CliCommand::Run {
                config: PathBuf::from("s.toml")
            }
        );
        assert_eq!(
            parse_args(["--config=t.toml"]).unwrap(),
            CliCommand::Run {
                config: PathBuf::from("t.toml")
            }
        );
        assert_eq!(parse_args(["-h"]).unwrap(), CliCommand::Help);
        assert!(parse_args(["-n", "1"]).is_err());
        match parse_args(Vec::<String>::new()).unwrap() {
            CliCommand::Run { config } => assert!(config.ends_with(Path::new("system").join("system.toml"))),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn parses_emergency_commands() {
        let cmd = parse_args([
            "emergency",
            "suspend",
            "B0010000002",
            "--reason",
            "compromised password",
            "--operator",
            "operator1",
        ])
        .unwrap();
        assert_eq!(
            cmd,
            CliCommand::Emergency {
                admin: DEFAULT_ADMIN.into(),
                action: EmergencyAction::Suspend {
                    account: "B0010000002".into(),
                    reason: "compromised password".into(),
                    operator: "operator1".into(),
                    request_id: None
                },
            }
        );
        assert_eq!(
            parse_args(["emergency", "status", "--admin", "127.0.0.1:17779"]).unwrap(),
            CliCommand::Emergency {
                admin: "127.0.0.1:17779".into(),
                action: EmergencyAction::Status
            }
        );
        assert_eq!(
            parse_args(["emergency", "inspect"]).unwrap(),
            CliCommand::Emergency {
                admin: DEFAULT_ADMIN.into(),
                action: EmergencyAction::Inspect
            }
        );
        assert_eq!(
            parse_args(["emergency", "repair", "--drop", "3"]).unwrap(),
            CliCommand::Emergency {
                admin: DEFAULT_ADMIN.into(),
                action: EmergencyAction::Repair { drop: 3 }
            }
        );
        for bad in [
            vec!["emergency"],
            vec!["emergency", "suspend", "B0010000002"],
            vec!["emergency", "suspend", "--reason", "x"],
            vec!["emergency", "repair"],
            vec!["emergency", "repair", "--drop", "x"],
            vec!["emergency", "status", "extra"],
            vec!["emergency", "wipe"],
        ] {
            assert!(parse_args(bad.clone()).is_err(), "{bad:?}");
        }
    }

    fn send_of(args: &[&str]) -> SendArgs {
        let mut v = vec!["announce", "send"];
        v.extend_from_slice(args);
        match parse_args(v).unwrap() {
            CliCommand::Announce {
                action: AnnounceAction::Send(s),
                admin,
            } => {
                assert_eq!(admin, DEFAULT_ADMIN);
                *s
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn parses_announce_commands() {
        use kunlun_common::announce::ScheduleRequest;
        // What the deployment scripts send.
        let s = send_of(&[
            "--code",
            "maintenance_upgrade",
            "--param",
            "minutes=5",
            "--minutes",
            "5",
            "--until-restart",
            "--audience",
            "all",
            "--operator",
            "ops",
            "--request-id",
            "maint-20261118T093000Z-12345",
            "--wait",
            "3",
        ]);
        assert_eq!(
            (s.code.as_str(), s.params.clone(), s.minutes, s.until_restart, s.wait_ms),
            (
                "maintenance_upgrade",
                vec![("minutes".to_string(), "5".to_string())],
                Some(5),
                true,
                3_000
            )
        );
        let body = s.body().unwrap();
        assert_eq!(
            body.schedule,
            ScheduleRequest::Once {
                start_us: None,
                start_local: None,
                minutes: Some(5),
                until_us: None
            }
        );
        assert_eq!(
            (
                body.operator.as_str(),
                body.request_id.as_deref(),
                body.audience.as_deref(),
                body.wait_ms
            ),
            ("ops", Some("maint-20261118T093000Z-12345"), Some("all"), Some(3_000))
        );
        let v = serde_json::to_value(&body).unwrap();
        assert_eq!(v["code"], "maintenance_upgrade");
        assert_eq!(v["schedule"], json!({"kind": "once", "minutes": 5}));
        assert_eq!(v["texts"], json!({}));
        // Without --minutes: instant; --wait defaults to 3 s.
        let s = send_of(&["--code", "maintenance_done"]);
        assert_eq!((s.minutes, s.wait_ms), (None, 3_000));
        assert_eq!(
            s.body().unwrap().schedule,
            ScheduleRequest::Once {
                start_us: None,
                start_local: None,
                minutes: None,
                until_us: None
            }
        );
        // Free text, a local start, an RFC 3339 end.
        let s = send_of(&[
            "--code",
            "custom",
            "--text-zh",
            "测试公告",
            "--text-en",
            "test",
            "--start",
            "16:00",
            "--until",
            "2026-11-18T17:00:00+08:00",
            "--severity",
            "warning",
        ]);
        let b = s.body().unwrap();
        assert_eq!(
            (b.texts.zh_cn.as_deref(), b.texts.en.as_deref(), b.severity.as_deref()),
            (Some("测试公告"), Some("test"), Some("warning"))
        );
        assert_eq!(
            b.schedule,
            ScheduleRequest::Once {
                start_us: None,
                start_local: Some("16:00".into()),
                minutes: None,
                until_us: Some(1_794_992_400_000_000)
            }
        );
        // Daily.
        let s = send_of(&[
            "--code",
            "custom",
            "--text-zh",
            "距收盘还有 10 分钟。",
            "--daily",
            "14:50",
            "--minutes",
            "10",
            "--days",
            "weekdays",
            "--to",
            "2026-12-31",
            "--wait",
            "0.5",
        ]);
        assert_eq!(s.wait_ms, 500);
        assert_eq!(
            s.body().unwrap().schedule,
            ScheduleRequest::Daily {
                at: "14:50".into(),
                minutes: 10,
                from: None,
                to: Some("2026-12-31".into()),
                days: Some("weekdays".into())
            }
        );
        // list, show, end, catalog.
        assert_eq!(
            parse_args(["announce", "list", "--all"]).unwrap(),
            CliCommand::Announce {
                admin: DEFAULT_ADMIN.into(),
                action: AnnounceAction::List { all: true }
            }
        );
        assert_eq!(
            parse_args(["announce", "show", "17", "--admin", "127.0.0.1:17779"]).unwrap(),
            CliCommand::Announce {
                admin: "127.0.0.1:17779".into(),
                action: AnnounceAction::Show { id: 17 }
            }
        );
        assert_eq!(
            parse_args(["announce", "catalog"]).unwrap(),
            CliCommand::Announce {
                admin: DEFAULT_ADMIN.into(),
                action: AnnounceAction::Catalog
            }
        );
        let end = |args: &[&str]| match parse_args(["announce", "end"].iter().chain(args).copied().collect::<Vec<_>>())
            .unwrap()
        {
            CliCommand::Announce {
                action:
                    AnnounceAction::End {
                        target,
                        reason,
                        operator,
                        ..
                    },
                ..
            } => (target, reason, operator),
            other => panic!("unexpected {other:?}"),
        };
        assert_eq!(
            end(&["17", "--operator", "ops"]),
            (EndTarget::Id(17), None, "ops".to_string())
        );
        assert_eq!(
            end(&[
                "--category",
                "maintenance",
                "--reason",
                "maintenance finished",
                "--operator",
                "ops"
            ]),
            (
                EndTarget::Category("maintenance".into()),
                Some("maintenance finished".into()),
                "ops".to_string()
            )
        );
        assert_eq!(
            end(&["--code", "maintenance_upgrade", "--operator", "x"]).0,
            EndTarget::Code("maintenance_upgrade".into())
        );
        for bad in [
            vec!["announce"],
            vec!["announce", "send"],
            vec!["announce", "send", "--code", "custom", "--minutes", "five"],
            vec!["announce", "send", "--code", "custom", "--param", "minutes"],
            vec![
                "announce", "send", "--code", "custom", "--param", "a=1", "--param", "a=2",
            ],
            vec![
                "announce",
                "send",
                "--code",
                "custom",
                "--daily",
                "14:50",
                "--until",
                "2026-11-18T17:00:00+08:00",
            ],
            vec!["announce", "send", "--code", "custom", "--days", "weekdays"],
            vec![
                "announce",
                "send",
                "--code",
                "custom",
                "--minutes",
                "5",
                "--until",
                "2026-11-18T17:00:00+08:00",
            ],
            vec!["announce", "send", "--code", "custom", "--start", "tomorrow"],
            vec!["announce", "send", "--code", "custom", "--wait", "-1"],
            vec!["announce", "end"],
            vec!["announce", "end", "17", "--category", "maintenance"],
            vec!["announce", "show", "x"],
            vec!["announce", "list", "extra"],
            vec!["announce", "purge"],
        ] {
            assert!(parse_args(bad.clone()).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn send_exit_codes_follow_the_delivery() {
        let ok = |result: Value| json!({ "result": result });
        assert_eq!(
            send_exit_code(
                200,
                &ok(
                    json!({"audience": "all", "delivered": {"dispatch": [{"service": "kunlun-dispatch", "sessions": 3, "acked_ms": 4}]}})
                )
            ),
            0
        );
        assert_eq!(
            send_exit_code(200, &ok(json!({"audience": "all", "delivered": {"dispatch": []}}))),
            3,
            "nobody acknowledged"
        );
        assert_eq!(
            send_exit_code(200, &ok(json!({"audience": "managers", "delivered": {"dispatch": []}}))),
            0,
            "not for clients"
        );
        assert_eq!(
            send_exit_code(200, &ok(json!({"audience": "all", "state": "scheduled"}))),
            0,
            "only scheduled"
        );
        assert_eq!(
            send_exit_code(
                200,
                &json!({"result": {"audience": "all", "delivered": {"dispatch": []}}, "replayed": true})
            ),
            0
        );
        assert_eq!(send_exit_code(409, &json!({"error": {"code": 4005}})), 1);
        assert_eq!(
            send_exit_code(404, &json!("not found")),
            1,
            "a kunlun-system without the endpoints"
        );
        assert_eq!(
            derived_request_id("maint-20261118T093000Z-12345", 17),
            "maint-20261118T093000Z-12345-17"
        );
        assert_eq!(derived_request_id(&"x".repeat(36), 1234).len(), 36);
    }

    #[test]
    fn load_config_validates() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("s.toml");
        std::fs::write(&p, "[ranges.order_id]\nblock_size = 0\n").unwrap();
        assert!(matches!(load_config(&p), Err(SystemError::Config(_))));
        std::fs::write(&p, "[system]\nbind = \"127.0.0.1:17777\"\n").unwrap();
        assert_eq!(load_config(&p).unwrap().system.bind, "127.0.0.1:17777");
    }
}
