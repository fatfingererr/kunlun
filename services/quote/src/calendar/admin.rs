//! `/admin/calendar` of the admin interface (loopback only): the status, and the
//! administrator's checks, decisions, emergency changes and imports.
//!
//! | Method | Path | Answer |
//! |---|---|---|
//! | GET | `/admin/calendar` | The calendar's status with every year (`CalendarStatus`: `calendar_version`, `sha256`, `version_applied_us`, `years`, `pending`, `last_run`, `next_run_us`, `retry`, `alerts`, `overrides`, `upcoming_holidays`, …), plus `fetches` (the newest requests to the exchange sites, oldest first), `loaded` and `load_error` (whether the stored rows could be read) and `crawl` (whether the crawler fetches) |
//! | POST | `/admin/calendar/check` | Run the crawler now and answer once the run is done (`last_run` is this run). 409 `crawl disabled` with `[calendar] crawl = false`, 409 while a run is in progress, 503 while the rows are not loaded |
//! | POST | `/admin/calendar/apply?year=Y&revision=N` | Apply pending version `N` of `Y`; the year's applied version and its other pending versions are superseded. 404 without that version, 409 when it is not pending |
//! | POST | `/admin/calendar/reject?year=Y&revision=N` | Reject pending version `N` of `Y` (404, 409 as for `apply`) |
//! | POST | `/admin/calendar/override` | Emergency change of one day: `{"date":"2027-07-21","closed":true,"reason":"…","actor":"…"}`; `closed = false` reopens a holiday (`closed` defaults to `true`). 400 for a weekend day or a day before today or after next year, 409 when the day already is so |
//! | POST | `/admin/calendar/override/revoke?id=I` | Revoke emergency change `I` (404 when none is in force) |
//! | POST | `/admin/calendar/import` | `{"year":2027,"actor":"…","reason":"…","text":"…"}`: the text of the annual notice, or one `YYYY-MM-DD` per line (`#` starts a comment), for last year to next year. A notice is checked with V1–V6, a list of dates with V1 and V4–V6, both with V8 against the applied version; the year is then applied with `source = import`. 400 with the broken rules, 409 when the applied version has the same dates (V9) |
//!
//! Parameters come from the query string or a JSON object body (the body wins). Every write
//! records its `actor` (at most 64 characters, `admin` when absent) and `reason` (`manual` when
//! absent, `import` for an import), is logged (`quote.calendar: admin.<action> …`) and answers
//! 200 with the status as `GET` does. Errors answer `{"error":"…"}`.
//!
//! With `[calendar] enabled = false` every path answers 404 `calendar disabled`; other paths
//! answer 404 `not found`.
//!
//! ```json
//! { "market": "cna", "as_of_us": 1794212400000000, "enabled": true, "calendar_version": 1,
//!   "sha256": "sha256:…", "version_applied_us": 1794207000000000,
//!   "years": [ { "year": 2025, "state": "missing" },
//!              { "year": 2026, "state": "applied", "revision": 1, "source": "file", "decided_by": "auto",
//!                "applied_us": 1794207000000000, "holiday_count": 19, "cross_check": "skipped" },
//!              { "year": 2027, "state": "missing", "provisional": ["2027-01-01"] } ],
//!   "pending": [], "last_run": null, "next_run_us": 1796214600000000, "retry": null, "alerts": [],
//!   "overrides": [], "upcoming_holidays": ["2027-01-01"],
//!   "fetches": [], "loaded": true, "load_error": null, "crawl": true }
//! ```

use std::collections::BTreeSet;

use chrono::{Datelike, NaiveDate};
use hyper::body::HttpBody;
use hyper::{Body, Method, Request, Response, StatusCode};
use kunlun_common::http_helpers::{json_error_response, json_response};
use kunlun_common::market::trading_calendar::sse::parse_notice;
use kunlun_common::market::trading_calendar::validate::{check_dates, check_notice, diff, summarize, CrossCheck};
use kunlun_common::market::trading_calendar::{content_sha256, is_weekday, ymd, RevisionSource, CALENDAR_MARKET};
use kunlun_common::quote::admin::RunInfo;
use serde_json::{Map, Value};
use tracing::info;

use super::crawler::{apply_rows, replaced_source, RunRefused};
use super::schedule::Trigger;
use super::state::{CalendarState, RevisionStatus, ACTION_CREATE, ACTION_REVOKE};
use super::{CalendarService, CommitError};
use crate::core::admin::{query_params, AdminContext};
use crate::store::rows::{CalendarOverrideRow, CalendarRevisionRow, MAX_CALENDAR_ACTOR_CHARS};

/// Paths this module answers start with this.
pub const PREFIX: &str = "/admin/calendar";
/// `actor` of a write that names none.
pub const DEFAULT_ACTOR: &str = "admin";
/// `reason` of an administrator's write that gives none.
pub const REASON_MANUAL: &str = "manual";
/// `reason` of an import that gives none.
pub const REASON_IMPORT: &str = "import";
/// Largest request body (bytes).
pub const MAX_BODY_BYTES: usize = 256 * 1024;

/// A refused administrator's request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdminError {
    /// HTTP status of the answer
    pub status: StatusCode,
    /// Why
    pub message: String,
}

impl AdminError {
    fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }

    fn bad(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, message)
    }

    fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, message)
    }

    fn conflict(message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, message)
    }
}

impl From<CommitError<AdminError>> for AdminError {
    fn from(e: CommitError<AdminError>) -> Self {
        match e {
            CommitError::NotLoaded(e) => Self::new(StatusCode::SERVICE_UNAVAILABLE, e),
            CommitError::Refused(e) => e,
        }
    }
}

/// The text of an error answer: quotes, backslashes and control characters replaced.
fn sanitized(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '"' => '\'',
            '\\' => '/',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect()
}

fn error_response(e: &AdminError) -> Response<Body> {
    json_error_response(e.status, &sanitized(&e.message))
}

/// The parameters of a request: the query string and a JSON object body.
#[derive(Debug, Default)]
struct Args {
    query: Vec<(String, String)>,
    body: Map<String, Value>,
}

impl Args {
    fn get(&self, key: &str) -> Option<String> {
        let from_body = self.body.get(key).and_then(|v| match v {
            Value::String(s) => Some(s.clone()),
            Value::Number(n) => Some(n.to_string()),
            Value::Bool(b) => Some(b.to_string()),
            _ => None,
        });
        from_body
            .or_else(|| self.query.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone()))
            .filter(|v| !v.trim().is_empty())
    }

    fn required(&self, key: &str) -> Result<String, AdminError> {
        self.get(key)
            .ok_or_else(|| AdminError::bad(format!("{key} is required")))
    }

    fn number<T: std::str::FromStr>(&self, key: &str) -> Result<T, AdminError> {
        let v = self.required(key)?;
        v.trim()
            .parse()
            .map_err(|_| AdminError::bad(format!("{key} {v:?} is not a number")))
    }

    fn flag(&self, key: &str, default: bool) -> Result<bool, AdminError> {
        match self.get(key).as_deref().map(str::trim) {
            None => Ok(default),
            Some("true" | "1") => Ok(true),
            Some("false" | "0") => Ok(false),
            Some(v) => Err(AdminError::bad(format!("{key} {v:?} must be true or false"))),
        }
    }

    fn actor(&self) -> Result<String, AdminError> {
        let actor = self
            .get("actor")
            .map_or_else(|| DEFAULT_ACTOR.to_string(), |a| a.trim().to_string());
        if actor.chars().count() > MAX_CALENDAR_ACTOR_CHARS || actor.chars().any(char::is_control) {
            return Err(AdminError::bad(format!(
                "actor must be at most {MAX_CALENDAR_ACTOR_CHARS} characters without control characters"
            )));
        }
        Ok(actor)
    }

    fn reason(&self, default: &str) -> String {
        self.get("reason")
            .map_or_else(|| default.to_string(), |r| r.trim().to_string())
    }
}

async fn read_body(mut body: Body) -> Result<Vec<u8>, AdminError> {
    let mut out = Vec::new();
    while let Some(chunk) = body.data().await {
        let chunk = chunk.map_err(|e| AdminError::bad(format!("cannot read the body: {e}")))?;
        if out.len() + chunk.len() > MAX_BODY_BYTES {
            return Err(AdminError::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                format!("the body is larger than {MAX_BODY_BYTES} bytes"),
            ));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

async fn args(req: Request<Body>) -> Result<Args, AdminError> {
    let query = query_params(req.uri().query());
    let bytes = read_body(req.into_body()).await?;
    if bytes.iter().all(u8::is_ascii_whitespace) {
        return Ok(Args {
            query,
            body: Map::new(),
        });
    }
    match serde_json::from_slice::<Value>(&bytes) {
        Ok(Value::Object(body)) => Ok(Args { query, body }),
        Ok(_) => Err(AdminError::bad("the body must be a JSON object")),
        Err(e) => Err(AdminError::bad(format!("the body is not JSON: {e}"))),
    }
}

/// Answer one request whose path starts with [`PREFIX`].
pub async fn route(ctx: &AdminContext, req: Request<Body>) -> Response<Body> {
    let Some(calendar) = ctx.calendar.as_ref() else {
        return json_error_response(StatusCode::NOT_FOUND, "calendar disabled");
    };
    let path = req.uri().path().to_string();
    let method = req.method().clone();
    match (method, path.as_str()) {
        (Method::GET, "/admin/calendar") => json_response(StatusCode::OK, &calendar.admin_view()),
        (
            Method::POST,
            "/admin/calendar/check"
            | "/admin/calendar/apply"
            | "/admin/calendar/reject"
            | "/admin/calendar/override"
            | "/admin/calendar/override/revoke"
            | "/admin/calendar/import",
        ) => {
            let done = match args(req).await {
                Ok(a) => write(calendar, &path, &a).await,
                Err(e) => Err(e),
            };
            match done {
                Ok(()) => json_response(StatusCode::OK, &calendar.admin_view()),
                Err(e) => error_response(&e),
            }
        }
        _ => json_error_response(StatusCode::NOT_FOUND, "not found"),
    }
}

async fn write(cal: &CalendarService, path: &str, a: &Args) -> Result<(), AdminError> {
    match path {
        "/admin/calendar/check" => cal.check().await.map(|_| ()),
        "/admin/calendar/apply" => cal.apply_revision(
            a.number("year")?,
            a.number("revision")?,
            &a.actor()?,
            &a.reason(REASON_MANUAL),
        ),
        "/admin/calendar/reject" => cal.reject_revision(
            a.number("year")?,
            a.number("revision")?,
            &a.actor()?,
            &a.reason(REASON_MANUAL),
        ),
        "/admin/calendar/override" => {
            let date = ymd::parse(&a.required("date")?).map_err(AdminError::bad)?;
            cal.add_override(date, a.flag("closed", true)?, &a.actor()?, &a.reason(REASON_MANUAL))
                .map(|_| ())
        }
        "/admin/calendar/override/revoke" => {
            cal.revoke_override(a.number("id")?, &a.actor()?, &a.reason(REASON_MANUAL))
        }
        "/admin/calendar/import" => cal
            .import_year(
                a.number("year")?,
                &a.required("text")?,
                &a.actor()?,
                &a.reason(REASON_IMPORT),
            )
            .map(|_| ()),
        _ => Err(AdminError::not_found("not found")),
    }
}

/// The dates of an import.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Imported {
    /// The weekday holidays, ascending
    pub dates: Vec<NaiveDate>,
    /// The weekend closures a notice names
    pub weekend: Vec<NaiveDate>,
    /// `notice` or `dates`
    pub form: &'static str,
}

/// Read the text of an import of `year`: an annual notice when it mentions 休市 (checked with
/// V1–V6), otherwise one `YYYY-MM-DD` per line with `#` comments (checked with V1, V4–V6).
pub fn parse_import(year: i32, text: &str) -> Result<Imported, AdminError> {
    if text.contains("休市") {
        let notice =
            parse_notice(year, text).map_err(|e| AdminError::bad(format!("the notice text cannot be read: {e}")))?;
        let violations = check_notice(&notice);
        if !violations.is_empty() {
            return Err(AdminError::bad(summarize(&violations)));
        }
        return Ok(Imported {
            dates: notice.weekdays.into_iter().collect(),
            weekend: notice.weekend_closures.into_iter().collect(),
            form: "notice",
        });
    }
    let mut dates = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let line = line.split('#').next().unwrap_or_default().trim();
        if line.is_empty() {
            continue;
        }
        dates.push(ymd::parse(line).map_err(|e| AdminError::bad(format!("line {}: {e}", i + 1)))?);
    }
    let violations = check_dates(year, &dates);
    if !violations.is_empty() {
        return Err(AdminError::bad(summarize(&violations)));
    }
    dates.sort();
    Ok(Imported {
        dates,
        weekend: Vec::new(),
        form: "dates",
    })
}

/// The pending version `revision` of `year`.
fn pending_row<'a>(
    state: &'a CalendarState,
    year: i32,
    revision: u32,
    verb: &str,
) -> Result<&'a CalendarRevisionRow, AdminError> {
    let Some((row, status)) = state.current(year, revision) else {
        return Err(AdminError::not_found(format!("{year} has no revision {revision}")));
    };
    if status != RevisionStatus::Pending {
        return Err(AdminError::conflict(format!(
            "revision {revision} of {year} is {}; only a pending version can be {verb}",
            status.as_str()
        )));
    }
    Ok(row)
}

fn dates_of(row: Option<&CalendarRevisionRow>) -> BTreeSet<NaiveDate> {
    row.map(|r| r.holidays.iter().copied().collect()).unwrap_or_default()
}

fn list(dates: &[NaiveDate]) -> String {
    dates.iter().map(NaiveDate::to_string).collect::<Vec<_>>().join(",")
}

impl CalendarService {
    /// `POST /admin/calendar/check`: run the crawler now.
    pub async fn check(&self) -> Result<RunInfo, AdminError> {
        self.run_now(Trigger::Manual).await.map_err(|e| match e {
            RunRefused::CrawlDisabled => AdminError::conflict("crawl disabled"),
            RunRefused::Busy => AdminError::conflict("a run is in progress"),
            RunRefused::NotLoaded => {
                AdminError::new(StatusCode::SERVICE_UNAVAILABLE, "the calendar's rows are not loaded")
            }
        })
    }

    /// Apply pending version `revision` of `year`.
    pub fn apply_revision(&self, year: i32, revision: u32, actor: &str, reason: &str) -> Result<(), AdminError> {
        let (changed, holidays) = self.commit_with("admin.apply", |state, _, now| {
            let row = pending_row(state, year, revision, "applied")?;
            let applied = state.applied(year);
            let target = CalendarRevisionRow {
                status: RevisionStatus::Applied.as_str().into(),
                diff: diff(&dates_of(Some(row)), &dates_of(applied)),
                replaced_source: replaced_source(applied, &row.source),
                reason: reason.into(),
                decided_by: actor.into(),
                calendar_version: 0,
                decided_us: now,
                ..row.clone()
            };
            let holidays = target.holidays.len();
            Ok((apply_rows(state, target, actor, now), Vec::new(), holidays))
        })?;
        info!("quote.calendar: admin.apply year={year} revision={revision} holidays={holidays} changed={changed} actor=\"{actor}\" reason=\"{}\"", sanitized(reason));
        Ok(())
    }

    /// Reject pending version `revision` of `year`.
    pub fn reject_revision(&self, year: i32, revision: u32, actor: &str, reason: &str) -> Result<(), AdminError> {
        self.commit_with("admin.reject", |state, _, now| {
            let row = pending_row(state, year, revision, "rejected")?;
            let rejected = CalendarRevisionRow {
                status: RevisionStatus::Rejected.as_str().into(),
                reason: reason.into(),
                decided_by: actor.into(),
                calendar_version: 0,
                decided_us: now,
                ..row.clone()
            };
            Ok((vec![rejected], Vec::new(), ()))
        })?;
        info!(
            "quote.calendar: admin.reject year={year} revision={revision} actor=\"{actor}\" reason=\"{}\"",
            sanitized(reason)
        );
        Ok(())
    }

    /// Close (`closed`) or reopen `date` from now on; returns the change's id.
    pub fn add_override(&self, date: NaiveDate, closed: bool, actor: &str, reason: &str) -> Result<i64, AdminError> {
        let today = self.today();
        if !is_weekday(date) {
            return Err(AdminError::bad(format!("{date} is a weekend day, never a trading day")));
        }
        let last = NaiveDate::from_ymd_opt(today.year() + 1, 12, 31).unwrap_or(today);
        if date < today || date > last {
            return Err(AdminError::bad(format!(
                "{date} is not between today ({today}) and {last}"
            )));
        }
        let provisional_new_year = self.config().provisional_new_year;
        let (_, id) = self.commit_with("admin.override", |state, today, now| {
            let (holidays, provisional) = state.effective(today, provisional_new_year);
            let closed_now = holidays.contains(&date) || provisional.contains(&date);
            if closed_now == closed {
                return Err(AdminError::conflict(format!(
                    "{date} is already {}",
                    if closed { "closed" } else { "open" }
                )));
            }
            let mut id = now;
            while state.has_override(id) {
                id += 1;
            }
            let row = CalendarOverrideRow {
                id,
                action: ACTION_CREATE.into(),
                market: CALENDAR_MARKET.into(),
                day: date,
                closed,
                reason: reason.into(),
                actor: actor.into(),
                calendar_version: 0,
                at_us: now,
            };
            Ok((Vec::new(), vec![row], id))
        })?;
        info!(
            "quote.calendar: admin.override id={id} date={date} closed={closed} actor=\"{actor}\" reason=\"{}\"",
            sanitized(reason)
        );
        Ok(id)
    }

    /// Revoke emergency change `id`.
    pub fn revoke_override(&self, id: i64, actor: &str, reason: &str) -> Result<(), AdminError> {
        let (_, date) = self.commit_with("admin.revoke", |state, _, now| {
            let Some(o) = state.overrides_in_force().into_iter().find(|o| o.id == id) else {
                return Err(AdminError::not_found(format!("no emergency change {id} is in force")));
            };
            let row = CalendarOverrideRow {
                id,
                action: ACTION_REVOKE.into(),
                market: CALENDAR_MARKET.into(),
                day: o.date,
                closed: o.closed,
                reason: reason.into(),
                actor: actor.into(),
                calendar_version: 0,
                at_us: now,
            };
            Ok((Vec::new(), vec![row], o.date))
        })?;
        info!(
            "quote.calendar: admin.revoke id={id} date={date} actor=\"{actor}\" reason=\"{}\"",
            sanitized(reason)
        );
        Ok(())
    }

    /// Import the dates of `year` from `text` ([`parse_import`]) and apply them; returns the new
    /// revision.
    pub fn import_year(&self, year: i32, text: &str, actor: &str, reason: &str) -> Result<u32, AdminError> {
        let y = self.today().year();
        if !(y - 1..=y + 1).contains(&year) {
            return Err(AdminError::bad(format!(
                "year {year} is not between {} and {}",
                y - 1,
                y + 1
            )));
        }
        let imported = parse_import(year, text)?;
        let sha = content_sha256(text.as_bytes());
        let (changed, revision) = self.commit_with("admin.import", |state, _, now| {
            let applied = state.applied(year);
            let d = diff(&imported.dates.iter().copied().collect(), &dates_of(applied));
            if let Some(a) = applied {
                if d.shrinks() {
                    return Err(AdminError::bad(format!(
                        "V8: the import removes [{}] from the applied revision {}",
                        list(&d.removed),
                        a.revision
                    )));
                }
                if d.is_empty() {
                    return Err(AdminError::conflict(format!(
                        "V9: the applied revision {} of {year} has the same dates",
                        a.revision
                    )));
                }
            }
            let revision = state.next_revision(year);
            let target = CalendarRevisionRow {
                market: CALENDAR_MARKET.into(),
                year,
                revision,
                status: RevisionStatus::Applied.as_str().into(),
                source: RevisionSource::Import.as_str().into(),
                source_url: String::new(),
                notice_title: String::new(),
                notice_date: 0,
                content_sha256: sha.clone(),
                holidays: imported.dates.clone(),
                weekend_closures: imported.weekend.clone(),
                cross_check: CrossCheck::Skipped.as_str().into(),
                diff: d,
                replaced_source: replaced_source(applied, RevisionSource::Import.as_str()),
                reason: reason.into(),
                decided_by: actor.into(),
                calendar_version: 0,
                created_us: now,
                decided_us: now,
            };
            Ok((apply_rows(state, target, actor, now), Vec::new(), revision))
        })?;
        info!(
            "quote.calendar: admin.import year={year} revision={revision} form={} holidays={} changed={changed} actor=\"{actor}\" reason=\"{}\"",
            imported.form,
            imported.dates.len(),
            sanitized(reason)
        );
        Ok(revision)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOTICE_2027: &str =
        include_str!("../../../../common/src/market/trading_calendar/fixtures/sse_notice_2027_fictional.txt");

    #[test]
    fn imports_read_notices_and_date_lists() {
        let notice = parse_import(2027, NOTICE_2027).unwrap();
        assert_eq!((notice.form, notice.dates.len()), ("notice", 17));
        assert!(notice.weekend.contains(&NaiveDate::from_ymd_opt(2027, 1, 2).unwrap()));
        let text: String = notice.dates.iter().map(|d| format!("{d}  # holiday\n")).collect();
        let dates = parse_import(2027, &format!("# 2027\n\n{text}")).unwrap();
        assert_eq!((dates.form, dates.dates.clone()), ("dates", notice.dates.clone()));
        // Too few groups (V5: five holidays without June and September), a bad line, a broken
        // notice.
        let few: String = notice
            .dates
            .iter()
            .filter(|d| d.month() != 6 && d.month() != 9)
            .map(|d| format!("{d}\n"))
            .collect();
        let e = parse_import(2027, &few).unwrap_err();
        assert_eq!(e.status, StatusCode::BAD_REQUEST);
        assert!(e.message.starts_with("V5: "), "{}", e.message);
        assert!(parse_import(2027, "2027-01-01\n1 January\n")
            .unwrap_err()
            .message
            .starts_with("line 2: "));
        let wrong = NOTICE_2027.replace("1月1日（星期五）", "1月1日（星期四）");
        assert!(parse_import(2027, &wrong).unwrap_err().message.starts_with("V2: "));
        assert!(parse_import(2027, "休市")
            .unwrap_err()
            .message
            .contains("cannot be read"));
    }

    #[test]
    fn parameters_come_from_the_body_or_the_query() {
        let mut body = Map::new();
        body.insert("year".into(), Value::from(2027));
        body.insert("closed".into(), Value::Bool(false));
        body.insert("actor".into(), Value::from(" ops "));
        let a = Args {
            query: query_params(Some("year=2026&revision=3&reason=typo%20fixed&closed=true")),
            body,
        };
        assert_eq!(a.number::<i32>("year"), Ok(2027), "the body wins");
        assert_eq!(a.number::<u32>("revision"), Ok(3));
        assert_eq!(a.flag("closed", true), Ok(false));
        assert_eq!(a.actor(), Ok("ops".to_string()));
        assert_eq!(a.reason(REASON_MANUAL), "typo fixed");
        let none = Args::default();
        assert_eq!(
            (none.actor(), none.reason(REASON_IMPORT), none.flag("closed", true)),
            (Ok(DEFAULT_ACTOR.to_string()), REASON_IMPORT.to_string(), Ok(true))
        );
        assert_eq!(none.required("date").unwrap_err().status, StatusCode::BAD_REQUEST);
        let bad = Args {
            query: query_params(Some("year=x&closed=maybe")),
            body: Map::new(),
        };
        assert!(bad.number::<i32>("year").is_err() && bad.flag("closed", true).is_err());
        let long = Args {
            query: query_params(Some(&format!("actor={}", "a".repeat(65)))),
            body: Map::new(),
        };
        assert!(long.actor().is_err());
        assert_eq!(sanitized("a \"b\" \\ c\nd"), "a 'b' / c d");
    }
}
