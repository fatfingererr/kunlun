//! System announcements (公告): texts kunlun-system sends to every client session and every
//! manager-app session, created only on its own host through the loopback administration
//! interface (`kunlun-system announce …`).
//!
//! | Module | Contents |
//! |---|---|
//! | [`catalog`] | The announcement codes (`A1001`…`A9000`): slug, category, default severity, parameters, the zh-CN and en texts; parameter checks and rendering |
//! | [`schedule`] | Time rules: one window (`once`, an instant one without an end) or one window a day (`daily`), their occurrences in the configured time zone |
//! | [`wire`] | The client message (`Notification` kind 8 whose text is [`wire::AnnouncementWire`] JSON), and the K25 messages between kunlun-system and kunlun-dispatch (`0x08` push, `0x09` acknowledgment) |
//!
//! # Semantics
//!
//! - An instant announcement (no end, `minutes = 0`) goes once, at its start, to the sessions
//!   online at that moment; nobody gets it later.
//! - A lasting announcement holds a window `[start, end)`: the sessions online when it opens get
//!   it, and so does every session that logs in while it lasts.
//! - An announcement ended early stays as a tombstone (state `ended`, one `rev` higher) until its
//!   original end, so a client that missed the end while disconnected still learns it at login.
//! - A client keys what it holds by `(id, occ)`: the same `rev` again is a duplicate, a higher
//!   one replaces it, an `ended` it does not hold is ignored.
//!
//! # Texts
//!
//! Every language is at most [`MAX_TEXT_CHARS`] characters and [`MAX_TEXT_LINES`] lines without
//! control characters other than the line break; zh-CN holds only ASCII and GB2312 characters
//! (the trading App's font), en only printable ASCII ([`check_text`]).

pub mod catalog;
pub mod schedule;
pub mod wire;

#[cfg(test)]
mod tests;

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

pub use catalog::{lookup, lookup_code, CatalogEntry, ParamKind, ANNOUNCEMENT_CATALOG};
pub use schedule::{Days, Schedule, ScheduleRequest, Window};
pub use wire::{
    boot_text, AnnounceAck, AnnouncePush, AnnounceSubscribe, AnnounceSubscribeAnswer, AnnouncementWire, ItemState,
};

/// Most characters of the text of one language.
pub const MAX_TEXT_CHARS: usize = 300;
/// Most lines of the text of one language.
pub const MAX_TEXT_LINES: usize = 3;
/// Most characters of a parameter value.
pub const MAX_PARAM_CHARS: usize = 64;
/// Most bytes of the JSON text of one announcement on the client wire.
pub const MAX_WIRE_BYTES: usize = 4096;
/// Most minutes of a one-time window (seven days).
pub const MAX_ONCE_MINUTES: u32 = 10_080;
/// Most minutes of one daily occurrence.
pub const MAX_DAILY_MINUTES: u32 = 1_440;
/// Most days between `from` and `to` of a daily rule.
pub const MAX_DAILY_SPAN_DAYS: i64 = 366;
/// Most characters of the operator name recorded with a creation or an end.
pub const MAX_OPERATOR_CHARS: usize = 48;
/// Language tag of Simplified Chinese.
pub const LANG_ZH_CN: &str = "zh-CN";
/// Language tag of English.
pub const LANG_EN: &str = "en";

/// Number of an announcement, from 1.
pub type AnnouncementId = u64;

/// The code as people read it: `A` and four digits (`A1001`).
pub fn code_text(code: u16) -> String {
    format!("A{code:04}")
}

/// Category of an announcement: the thousands digit of its code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    /// 1000–1999: maintenance and upgrades.
    Maintenance,
    /// 2000–2999: a service of the system.
    Service,
    /// 3000–3999: market data and market days.
    Market,
    /// 4000–4999: trading rules.
    Trading,
    /// 5000–5999: releases of the trading App.
    Release,
    /// 9000–9999: anything else.
    General,
    /// A category this version does not know.
    #[default]
    #[serde(other)]
    Other,
}

impl Category {
    /// The known categories.
    pub const ALL: [Category; 6] = [
        Category::Maintenance,
        Category::Service,
        Category::Market,
        Category::Trading,
        Category::Release,
        Category::General,
    ];

    /// Text form, as on the wire.
    pub const fn as_str(self) -> &'static str {
        match self {
            Category::Maintenance => "maintenance",
            Category::Service => "service",
            Category::Market => "market",
            Category::Trading => "trading",
            Category::Release => "release",
            Category::General => "general",
            Category::Other => "other",
        }
    }

    /// A known category from its text form.
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.as_str() == s)
    }

    /// The category of `code` by its thousands digit.
    pub const fn of_code(code: u16) -> Option<Self> {
        match code / 1000 {
            1 => Some(Category::Maintenance),
            2 => Some(Category::Service),
            3 => Some(Category::Market),
            4 => Some(Category::Trading),
            5 => Some(Category::Release),
            9 => Some(Category::General),
            _ => None,
        }
    }

    /// zh-CN name.
    pub const fn zh_cn(self) -> &'static str {
        match self {
            Category::Maintenance => "维护",
            Category::Service => "服务",
            Category::Market => "行情",
            Category::Trading => "交易",
            Category::Release => "版本",
            Category::General | Category::Other => "一般",
        }
    }

    /// English name.
    pub const fn en(self) -> &'static str {
        match self {
            Category::Maintenance => "Maintenance",
            Category::Service => "Service",
            Category::Market => "Market",
            Category::Trading => "Trading",
            Category::Release => "Release",
            Category::General | Category::Other => "General",
        }
    }
}

/// How strongly a client presents an announcement: every one is listed, `warning` and above also
/// as a banner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    /// Listed only.
    #[default]
    Info,
    /// Listed and shown as a banner.
    Warning,
    /// Listed and shown as a banner, first.
    Critical,
    /// A severity this version does not know; presented like `warning`.
    #[serde(other)]
    Other,
}

impl Severity {
    /// The known severities.
    pub const ALL: [Severity; 3] = [Severity::Info, Severity::Warning, Severity::Critical];

    /// Text form, as on the wire.
    pub const fn as_str(self) -> &'static str {
        match self {
            Severity::Info => "info",
            Severity::Warning => "warning",
            Severity::Critical => "critical",
            Severity::Other => "other",
        }
    }

    /// A known severity from its text form.
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.as_str() == s)
    }

    /// Order of strength: 0 `info`, 1 `warning` (and an unknown severity), 2 `critical`.
    pub const fn rank(self) -> u8 {
        match self {
            Severity::Info => 0,
            Severity::Warning | Severity::Other => 1,
            Severity::Critical => 2,
        }
    }

    /// Whether a client shows it as a banner (`warning` and above).
    pub const fn is_banner(self) -> bool {
        self.rank() >= 1
    }

    /// zh-CN name.
    pub const fn zh_cn(self) -> &'static str {
        match self {
            Severity::Info => "一般",
            Severity::Warning | Severity::Other => "注意",
            Severity::Critical => "重要",
        }
    }

    /// English name.
    pub const fn en(self) -> &'static str {
        match self {
            Severity::Info => "Info",
            Severity::Warning | Severity::Other => "Warning",
            Severity::Critical => "Critical",
        }
    }
}

/// Who gets an announcement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Audience {
    /// Every trading session (trading App, DMA, kunlun-cli) through kunlun-dispatch.
    Clients,
    /// Every manager-app session.
    Managers,
    /// Both.
    #[default]
    All,
}

impl Audience {
    /// Every audience.
    pub const ALL: [Audience; 3] = [Audience::Clients, Audience::Managers, Audience::All];

    /// Text form, as on the wire.
    pub const fn as_str(self) -> &'static str {
        match self {
            Audience::Clients => "clients",
            Audience::Managers => "managers",
            Audience::All => "all",
        }
    }

    /// An audience from its text form.
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.as_str() == s)
    }

    /// Whether trading sessions get it.
    pub const fn includes_clients(self) -> bool {
        matches!(self, Audience::Clients | Audience::All)
    }

    /// Whether manager-app sessions get it.
    pub const fn includes_managers(self) -> bool {
        matches!(self, Audience::Managers | Audience::All)
    }
}

/// Where an announcement stands.
///
/// ```text
///            start not reached        in its window            end passed
/// create ──► scheduled ──────────────► active ────────────────► expired
///                │                       │
///                └──────── end ──────────┴──► ended (a tombstone until the original end)
/// daily: scheduled ⇄ active for every occurrence, expired after the last one
/// instant: scheduled ──(sent once at its start)──► expired
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// Its start (or the next occurrence) is still ahead.
    Scheduled,
    /// In its window now.
    Active,
    /// Ended early (also by a restart of kunlun-system with `until_restart`).
    Ended,
    /// Its last window is over, or an instant one was sent.
    Expired,
}

impl State {
    /// Text form, as on the wire.
    pub const fn as_str(self) -> &'static str {
        match self {
            State::Scheduled => "scheduled",
            State::Active => "active",
            State::Ended => "ended",
            State::Expired => "expired",
        }
    }

    /// Whether it may still be shown or ended: `scheduled` or `active`.
    pub const fn is_live(self) -> bool {
        matches!(self, State::Scheduled | State::Active)
    }
}

/// The rendered texts by language tag; any language may be absent, a client falls back to the
/// other one and then to the slug.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Texts {
    /// Simplified Chinese (ASCII and GB2312 only).
    #[serde(rename = "zh-CN", default, skip_serializing_if = "Option::is_none")]
    pub zh_cn: Option<String>,
    /// English (printable ASCII only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub en: Option<String>,
}

impl Texts {
    /// Both languages.
    pub fn new(zh_cn: impl Into<String>, en: impl Into<String>) -> Self {
        Self {
            zh_cn: Some(zh_cn.into()),
            en: Some(en.into()),
        }
    }

    /// Whether no language has a text.
    pub fn is_empty(&self) -> bool {
        self.zh_cn.is_none() && self.en.is_none()
    }

    /// The text of the preferred language, else the other one.
    pub fn pick(&self, prefer_zh_cn: bool) -> Option<&str> {
        let (first, second) = if prefer_zh_cn {
            (&self.zh_cn, &self.en)
        } else {
            (&self.en, &self.zh_cn)
        };
        first.as_deref().or(second.as_deref())
    }

    /// The same texts with empty (or blank) ones left out.
    pub fn without_blank(&self) -> Self {
        let keep = |t: &Option<String>| t.clone().filter(|s| !s.trim().is_empty());
        Self {
            zh_cn: keep(&self.zh_cn),
            en: keep(&self.en),
        }
    }
}

/// Why a request to create or end an announcement is refused: the `reason` of the E4005 answer
/// and a message naming what is wrong.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    /// `unknown_code`, `missing_param`, `unknown_param`, `bad_param`, `text_missing`,
    /// `text_too_long`, `text_too_many_lines`, `text_control_char`, `text_outside_gb2312`,
    /// `text_not_ascii`, `bad_schedule`, `bad_field`.
    pub reason: &'static str,
    /// What is wrong.
    pub message: String,
}

impl Refusal {
    /// A refusal with `reason`.
    pub fn new(reason: &'static str, message: impl Into<String>) -> Self {
        Self {
            reason,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.reason, self.message)
    }
}

impl std::error::Error for Refusal {}

/// Checks the text of language `lang` (`zh-CN` or `en`): not blank, at most `max_chars`
/// characters and `max_lines` lines, no control character but the line break, and only ASCII and
/// GB2312 (zh-CN) or printable ASCII (en). A refused zh-CN text names up to ten characters outside
/// GB2312.
pub fn check_text(lang: &str, text: &str, max_chars: usize, max_lines: usize) -> Result<(), Refusal> {
    if text.trim().is_empty() {
        return Err(Refusal::new("text_missing", format!("the {lang} text is empty")));
    }
    let chars = text.chars().count();
    if chars > max_chars {
        return Err(Refusal::new(
            "text_too_long",
            format!("the {lang} text has {chars} characters; at most {max_chars} are allowed"),
        ));
    }
    let lines = text.split('\n').count();
    if lines > max_lines {
        return Err(Refusal::new(
            "text_too_many_lines",
            format!("the {lang} text has {lines} lines; at most {max_lines} are allowed"),
        ));
    }
    if text.chars().any(|c| c.is_control() && c != '\n') {
        return Err(Refusal::new(
            "text_control_char",
            format!("the {lang} text holds a control character other than a line break"),
        ));
    }
    if lang == LANG_EN {
        let mut bad: Vec<char> = Vec::new();
        for c in text
            .chars()
            .filter(|c| !(c.is_ascii() && (!c.is_ascii_control() || *c == '\n')))
        {
            if !bad.contains(&c) && bad.len() < 10 {
                bad.push(c);
            }
        }
        if !bad.is_empty() {
            let list: String = bad.iter().collect();
            return Err(Refusal::new(
                "text_not_ascii",
                format!("the en text may only hold printable ASCII; found {list:?}"),
            ));
        }
    } else {
        let mut bad: Vec<char> = Vec::new();
        for c in text.chars().filter(|c| !crate::instrument::gb2312::is_displayable(*c)) {
            if !bad.contains(&c) && bad.len() < 10 {
                bad.push(c);
            }
        }
        if !bad.is_empty() {
            let list: Vec<String> = bad.iter().map(|c| format!("{c} (U+{:04X})", u32::from(*c))).collect();
            return Err(Refusal::new(
                "text_outside_gb2312",
                format!(
                    "the {lang} text holds characters outside GB2312 and ASCII: {}",
                    list.join(", ")
                ),
            ));
        }
    }
    Ok(())
}

/// Checks every text present ([`check_text`]); with `require_one`, at least one language must
/// have a text (`text_missing`).
pub fn check_texts(texts: &Texts, max_chars: usize, max_lines: usize, require_one: bool) -> Result<(), Refusal> {
    if require_one && texts.is_empty() {
        return Err(Refusal::new(
            "text_missing",
            "the announcement needs a text in at least one language (--text-zh or --text-en)",
        ));
    }
    if let Some(t) = &texts.zh_cn {
        check_text(LANG_ZH_CN, t, max_chars, max_lines)?;
    }
    if let Some(t) = &texts.en {
        check_text(LANG_EN, t, max_chars, max_lines)?;
    }
    Ok(())
}

/// Checks an operator name (at most [`MAX_OPERATOR_CHARS`] characters, no control characters)
/// and returns the name recorded: `host:<operator>`, `host:unknown` when blank.
pub fn host_operator(operator: &str) -> Result<String, Refusal> {
    let t = operator.trim();
    if t.chars().count() > MAX_OPERATOR_CHARS {
        return Err(Refusal::new(
            "bad_field",
            format!("operator has more than {MAX_OPERATOR_CHARS} characters"),
        ));
    }
    if t.chars().any(char::is_control) {
        return Err(Refusal::new(
            "bad_field",
            "operator must not contain control characters",
        ));
    }
    Ok(format!("host:{}", if t.is_empty() { "unknown" } else { t }))
}

/// One announcement as the administration interface and `announcement.list` show it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnnouncementView {
    /// Number.
    pub id: AnnouncementId,
    /// Revision: 1 at creation, one more for an end.
    pub rev: u32,
    /// Where it stands now.
    pub state: State,
    /// Instant: sent once at its start (or at each daily start), never in a window.
    pub flash: bool,
    /// Code (`1001`).
    pub code: u16,
    /// Slug of the code.
    pub slug: String,
    /// Category.
    pub category: Category,
    /// Severity.
    pub severity: Severity,
    /// Who gets it.
    pub audience: Audience,
    /// Parameters as given.
    #[serde(default)]
    pub params: BTreeMap<String, String>,
    /// Rendered texts.
    #[serde(default)]
    pub texts: Texts,
    /// Time rule.
    pub schedule: Schedule,
    /// The window now, else the next one, else the last one (none for a daily rule without
    /// occurrences).
    #[serde(default)]
    pub window: Option<Window>,
    /// Ends when kunlun-system restarts.
    #[serde(default)]
    pub until_restart: bool,
    /// Creation time.
    pub created_us: i64,
    /// Who created it: `host:<operator>`.
    pub created_by: String,
    /// When it ended early.
    #[serde(default)]
    pub ended_us: Option<i64>,
    /// Why: the operator's reason, or `restart`.
    #[serde(default)]
    pub end_reason: Option<String>,
    /// Who ended it: `host:<operator>`; none for a restart.
    #[serde(default)]
    pub ended_by: Option<String>,
}

/// One change of an announcement, as `GET /admin/announcements/{id}` lists them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevisionRow {
    /// Revision after the change.
    pub rev: u32,
    /// `create`, `end` or `restart_end`.
    pub op: String,
    /// When.
    pub ts_us: i64,
    /// Who: `host:<operator>`; none for a restart.
    #[serde(default)]
    pub by: Option<String>,
    /// Why (an end).
    #[serde(default)]
    pub reason: Option<String>,
    /// Idempotency key of the request.
    #[serde(default)]
    pub request_id: Option<String>,
}

/// What kunlun-dispatch reported for a push: the sessions it queued the announcement for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DispatchDelivery {
    /// The acknowledging service (`kunlun-dispatch`).
    pub service: String,
    /// Sessions the push was queued for.
    pub sessions: u64,
    /// Milliseconds from the push to the acknowledgment.
    pub acked_ms: u64,
}

/// How a creation or an end reached the sessions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Delivery {
    /// Start of kunlun-system that pushed (16 lowercase hex digits).
    pub boot: String,
    /// The set that carries the change (lasting announcements and ends).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub set_rev: Option<u64>,
    /// The push of an instant announcement.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flash_seq: Option<u64>,
    /// Every kunlun-dispatch that acknowledged within the wait; empty when none did.
    #[serde(default)]
    pub dispatch: Vec<DispatchDelivery>,
    /// Manager-app sessions the event was queued for.
    #[serde(default)]
    pub managers: u64,
    /// Milliseconds waited for the acknowledgments.
    #[serde(default)]
    pub waited_ms: u64,
}

/// Result of a creation or an end: the announcement and, when it was pushed, how it was
/// delivered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnnouncementResult {
    /// The announcement after the request.
    #[serde(flatten)]
    pub view: AnnouncementView,
    /// The delivery; absent while it is only scheduled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivered: Option<Delivery>,
}

/// One announcement with every change (`GET /admin/announcements/{id}`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnnouncementDetail {
    /// The announcement now.
    #[serde(flatten)]
    pub view: AnnouncementView,
    /// Its changes, oldest first.
    #[serde(default)]
    pub revisions: Vec<RevisionRow>,
}
