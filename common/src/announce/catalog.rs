//! The announcement codes: a code is a `u16` whose thousands digit is its category, shown as `A`
//! and four digits; each has a slug, a default severity, its parameters and the texts of both
//! languages with `{name}` placeholders.
//!
//! | Range | Category | Default severity | Codes |
//! |---|---|---|---|
//! | 1000–1999 | `maintenance` | `warning` (A1004 `info`) | A1001 `maintenance_upgrade`, A1002 `maintenance_restart`, A1003 `maintenance_scheduled`, A1004 `maintenance_done`, A1005 `maintenance_extended` |
//! | 2000–2999 | `service` | `warning` (A2002 `info`) | A2001 `service_degraded`, A2002 `service_recovered` |
//! | 3000–3999 | `market` | `warning` (A3002, A3003 `info`) | A3001 `market_data_delayed`, A3002 `market_data_recovered`, A3003 `market_holiday` |
//! | 4000–4999 | `trading` | `info` | A4001 `risk_policy_changed` |
//! | 5000–5999 | `release` | `info` | A5001 `app_release_available` |
//! | 9000–9999 | `general` | `info` | A9000 `custom` (the operator gives the text) |
//!
//! Parameter values are strings of at most [`MAX_PARAM_CHARS`](super::MAX_PARAM_CHARS) characters,
//! checked by kind ([`ParamKind`]); kunlun-system renders the texts once, at creation
//! ([`render`]), and the operator may give either language's text instead.

use std::collections::BTreeMap;

use serde::Serialize;

use super::{Category, Refusal, Severity, MAX_PARAM_CHARS};

/// Kind of a parameter: how its value is checked and shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ParamKind {
    /// A whole number (digits, at most nine).
    Int,
    /// A local time `HH:MM`, or an RFC 3339 instant: shown `16:00` on the announcement's start
    /// day, `11-19 16:00` on another day.
    Time,
    /// A date `YYYY-MM-DD`: shown `11月19日` / `Nov 19`.
    Date,
    /// A trading-App version `MAJOR.MINOR.PATCH`.
    Version,
    /// A service: `quote`, `dispatch`, `account`, `position`, `system`.
    Service,
    /// A market: `cna`, `fx`.
    Market,
}

impl ParamKind {
    /// Text form.
    pub const fn as_str(self) -> &'static str {
        match self {
            ParamKind::Int => "int",
            ParamKind::Time => "time",
            ParamKind::Date => "date",
            ParamKind::Version => "version",
            ParamKind::Service => "service",
            ParamKind::Market => "market",
        }
    }
}

/// The services a `service` parameter names: value, zh-CN name, English name.
pub const SERVICE_NAMES: [(&str, &str, &str); 5] = [
    ("quote", "行情服务", "Market data service"),
    ("dispatch", "分发服务", "Dispatch service"),
    ("account", "账户服务", "Account service"),
    ("position", "仓位服务", "Position service"),
    ("system", "系统服务", "System service"),
];

/// The markets a `market` parameter names: value, zh-CN name, English name.
pub const MARKET_NAMES: [(&str, &str, &str); 2] = [("cna", "A股", "China A-shares"), ("fx", "外汇", "FX")];

/// One announcement code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct CatalogEntry {
    /// Code (`1001`).
    pub code: u16,
    /// Slug.
    pub slug: &'static str,
    /// Category (the thousands digit of the code).
    pub category: Category,
    /// Severity unless the request names one.
    pub severity: Severity,
    /// Parameters, every one required.
    pub params: &'static [(&'static str, ParamKind)],
    /// zh-CN text with `{name}` placeholders; empty for `custom`.
    pub zh_cn: &'static str,
    /// English text with `{name}` placeholders; empty for `custom`.
    pub en: &'static str,
}

impl CatalogEntry {
    /// Whether the operator supplies the text (`custom`).
    pub const fn is_custom(&self) -> bool {
        self.zh_cn.is_empty() && self.en.is_empty()
    }
}

const fn entry(
    code: u16,
    slug: &'static str,
    category: Category,
    severity: Severity,
    params: &'static [(&'static str, ParamKind)],
    zh_cn: &'static str,
    en: &'static str,
) -> CatalogEntry {
    CatalogEntry {
        code,
        slug,
        category,
        severity,
        params,
        zh_cn,
        en,
    }
}

/// Every announcement code; codes and slugs appear once each.
pub const ANNOUNCEMENT_CATALOG: &[CatalogEntry] = &[
    entry(
        1001,
        "maintenance_upgrade",
        Category::Maintenance,
        Severity::Warning,
        &[("minutes", ParamKind::Int)],
        "系统维护升级中，预计 {minutes} 分钟后恢复。",
        "System maintenance and upgrade in progress; expected back in about {minutes} minutes.",
    ),
    entry(
        1002,
        "maintenance_restart",
        Category::Maintenance,
        Severity::Warning,
        &[("at", ParamKind::Time), ("minutes", ParamKind::Int)],
        "系统将于 {at} 重新启动，约 {minutes} 分钟内无法连接。",
        "The system will restart at {at} and be unavailable for about {minutes} minutes.",
    ),
    entry(
        1003,
        "maintenance_scheduled",
        Category::Maintenance,
        Severity::Warning,
        &[("start", ParamKind::Time), ("end", ParamKind::Time)],
        "系统将于 {start} 至 {end} 进行维护，期间无法交易。",
        "Scheduled maintenance from {start} to {end}; trading is unavailable during this time.",
    ),
    entry(
        1004,
        "maintenance_done",
        Category::Maintenance,
        Severity::Info,
        &[],
        "系统维护已完成，服务已恢复。",
        "Maintenance is complete; services are back.",
    ),
    entry(
        1005,
        "maintenance_extended",
        Category::Maintenance,
        Severity::Warning,
        &[("until", ParamKind::Time)],
        "系统维护时间延长，预计 {until} 恢复。",
        "Maintenance is taking longer than planned; expected back at {until}.",
    ),
    entry(
        2001,
        "service_degraded",
        Category::Service,
        Severity::Warning,
        &[("service", ParamKind::Service)],
        "{service}暂时不稳定，正在处理。",
        "{service} is temporarily unstable; we are working on it.",
    ),
    entry(
        2002,
        "service_recovered",
        Category::Service,
        Severity::Info,
        &[("service", ParamKind::Service)],
        "{service}已恢复正常。",
        "{service} is back to normal.",
    ),
    entry(
        3001,
        "market_data_delayed",
        Category::Market,
        Severity::Warning,
        &[("market", ParamKind::Market)],
        "{market}行情数据延迟，价格可能不是最新。",
        "{market} market data is delayed; prices may not be current.",
    ),
    entry(
        3002,
        "market_data_recovered",
        Category::Market,
        Severity::Info,
        &[("market", ParamKind::Market)],
        "{market}行情数据已恢复。",
        "{market} market data has recovered.",
    ),
    entry(
        3003,
        "market_holiday",
        Category::Market,
        Severity::Info,
        &[("market", ParamKind::Market), ("date", ParamKind::Date)],
        "{market}于 {date} 休市。",
        "{market} is closed on {date}.",
    ),
    entry(
        4001,
        "risk_policy_changed",
        Category::Trading,
        Severity::Info,
        &[],
        "风控规则已调整，请查看计划页。",
        "Risk rules have changed; see the Plan tab.",
    ),
    entry(
        5001,
        "app_release_available",
        Category::Release,
        Severity::Info,
        &[("version", ParamKind::Version)],
        "交易程序新版本 {version} 已发布，下次启动时会提示更新。",
        "Trading App {version} is available; you will be offered the update at the next start.",
    ),
    entry(9000, "custom", Category::General, Severity::Info, &[], "", ""),
];

/// The entry of `code`.
pub fn lookup_code(code: u16) -> Option<&'static CatalogEntry> {
    ANNOUNCEMENT_CATALOG.iter().find(|e| e.code == code)
}

/// The entry a request names: its slug, its number (`1001`) or its code text (`A1001`).
pub fn lookup(name: &str) -> Option<&'static CatalogEntry> {
    let t = name.trim();
    let digits = t.strip_prefix('A').or_else(|| t.strip_prefix('a')).unwrap_or(t);
    match digits.parse::<u16>() {
        Ok(code) if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) => lookup_code(code),
        _ => ANNOUNCEMENT_CATALOG.iter().find(|e| e.slug == t),
    }
}

fn is_hhmm(s: &str) -> bool {
    chrono::NaiveTime::parse_from_str(s, "%H:%M").is_ok() && s.len() == 5
}

fn is_date(s: &str) -> bool {
    s.len() == 10 && chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").is_ok()
}

/// Checks one value of `kind`.
pub fn check_value(kind: ParamKind, value: &str) -> Result<(), String> {
    let ok = match kind {
        ParamKind::Int => !value.is_empty() && value.len() <= 9 && value.bytes().all(|b| b.is_ascii_digit()),
        ParamKind::Time => is_hhmm(value) || chrono::DateTime::parse_from_rfc3339(value).is_ok(),
        ParamKind::Date => is_date(value),
        ParamKind::Version => {
            let parts: Vec<&str> = value.split('.').collect();
            parts.len() == 3
                && parts
                    .iter()
                    .all(|p| !p.is_empty() && p.len() <= 9 && p.bytes().all(|b| b.is_ascii_digit()))
        }
        ParamKind::Service => SERVICE_NAMES.iter().any(|(v, _, _)| *v == value),
        ParamKind::Market => MARKET_NAMES.iter().any(|(v, _, _)| *v == value),
    };
    if ok {
        return Ok(());
    }
    let want = match kind {
        ParamKind::Int => "a whole number".to_string(),
        ParamKind::Time => "a time HH:MM or an RFC 3339 instant".to_string(),
        ParamKind::Date => "a date YYYY-MM-DD".to_string(),
        ParamKind::Version => "a version MAJOR.MINOR.PATCH".to_string(),
        ParamKind::Service => format!(
            "one of {}",
            SERVICE_NAMES.iter().map(|(v, _, _)| *v).collect::<Vec<_>>().join(", ")
        ),
        ParamKind::Market => format!(
            "one of {}",
            MARKET_NAMES.iter().map(|(v, _, _)| *v).collect::<Vec<_>>().join(", ")
        ),
    };
    Err(format!("{value:?} is not {want}"))
}

/// Checks the parameters of a request against `entry`: only declared names (`unknown_param`),
/// every declared one present (`missing_param`), values within
/// [`MAX_PARAM_CHARS`](super::MAX_PARAM_CHARS) and of their kind (`bad_param`).
pub fn check_params(entry: &CatalogEntry, params: &BTreeMap<String, String>) -> Result<(), Refusal> {
    for (name, value) in params {
        let Some((_, kind)) = entry.params.iter().find(|(n, _)| n == name) else {
            let known: Vec<&str> = entry.params.iter().map(|(n, _)| *n).collect();
            let known = if known.is_empty() {
                "none".to_string()
            } else {
                known.join(", ")
            };
            return Err(Refusal::new(
                "unknown_param",
                format!("{} takes no parameter {name:?} (its parameters: {known})", entry.slug),
            ));
        };
        if value.chars().count() > MAX_PARAM_CHARS || value.chars().any(char::is_control) {
            return Err(Refusal::new(
                "bad_param",
                format!("parameter {name} must be at most {MAX_PARAM_CHARS} characters without control characters"),
            ));
        }
        check_value(*kind, value).map_err(|e| Refusal::new("bad_param", format!("parameter {name}: {e}")))?;
    }
    if let Some((name, kind)) = entry.params.iter().find(|(n, _)| !params.contains_key(*n)) {
        return Err(Refusal::new(
            "missing_param",
            format!(
                "{} needs parameter {name} ({}): --param {name}=…",
                entry.slug,
                kind.as_str()
            ),
        ));
    }
    Ok(())
}

#[cfg(feature = "timezone")]
mod render_tz {
    use chrono::{DateTime, Datelike, NaiveDate, Utc};
    use chrono_tz::Tz;

    use super::*;
    use crate::announce::Texts;

    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];

    /// How `value` of `kind` reads in a text; `zh_cn` picks the language, `reference_day` is the
    /// local date of the announcement's start.
    pub fn show_value(kind: ParamKind, value: &str, zh_cn: bool, tz: Tz, reference_day: NaiveDate) -> String {
        let named = |table: &[(&str, &str, &str)]| {
            table
                .iter()
                .find(|(v, _, _)| *v == value)
                .map(|(_, z, e)| if zh_cn { z.to_string() } else { e.to_string() })
        };
        match kind {
            ParamKind::Int | ParamKind::Version => value.to_string(),
            ParamKind::Service => named(&SERVICE_NAMES).unwrap_or_else(|| value.to_string()),
            ParamKind::Market => named(&MARKET_NAMES).unwrap_or_else(|| value.to_string()),
            ParamKind::Date => match NaiveDate::parse_from_str(value, "%Y-%m-%d") {
                Ok(d) if zh_cn => format!("{}月{}日", d.month(), d.day()),
                Ok(d) => format!("{} {}", MONTHS[d.month0() as usize], d.day()),
                Err(_) => value.to_string(),
            },
            ParamKind::Time => {
                if is_hhmm(value) {
                    return value.to_string();
                }
                match DateTime::parse_from_rfc3339(value) {
                    Ok(t) => {
                        let local = t.with_timezone(&Utc).with_timezone(&tz);
                        if local.date_naive() == reference_day {
                            local.format("%H:%M").to_string()
                        } else {
                            local.format("%m-%d %H:%M").to_string()
                        }
                    }
                    Err(_) => value.to_string(),
                }
            }
        }
    }

    /// The texts of `entry` with `params` filled in (both languages), with the operator's
    /// `overrides` taking the place of a language they give. `custom` needs at least one
    /// override (`text_missing`). The parameters must have passed [`check_params`].
    pub fn render(
        entry: &CatalogEntry,
        params: &BTreeMap<String, String>,
        overrides: &Texts,
        tz: Tz,
        reference_us: i64,
    ) -> Result<Texts, Refusal> {
        let overrides = overrides.without_blank();
        if entry.is_custom() {
            if overrides.is_empty() {
                return Err(Refusal::new(
                    "text_missing",
                    "custom needs a text in at least one language (--text-zh or --text-en)",
                ));
            }
            return Ok(overrides);
        }
        let day = DateTime::<Utc>::from_timestamp_micros(reference_us)
            .unwrap_or_default()
            .with_timezone(&tz)
            .date_naive();
        let fill = |template: &str, zh_cn: bool| {
            let mut out = template.to_string();
            for (name, kind) in entry.params {
                if let Some(v) = params.get(*name) {
                    out = out.replace(&format!("{{{name}}}"), &show_value(*kind, v, zh_cn, tz, day));
                }
            }
            out
        };
        Ok(Texts {
            zh_cn: Some(overrides.zh_cn.unwrap_or_else(|| fill(entry.zh_cn, true))),
            en: Some(overrides.en.unwrap_or_else(|| fill(entry.en, false))),
        })
    }
}

#[cfg(feature = "timezone")]
pub use render_tz::{render, show_value};
