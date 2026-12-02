//! A-share trading calendar: the snapshot kunlun-quote serves, the parsers of the exchange
//! sources it is built from, and the checks that decide whether a parsed year is applied.
//!
//! | Module | Contents |
//! |---|---|
//! | this module | [`CalendarSnapshot`] (the effective calendar with its version and `sha256`), [`OverrideView`], the [`ymd`] date format, [`effective`], [`sha256_of`], [`RevisionSource`], [`ParseError`] |
//! | [`text`] | Character normalization, HTML to text, link extraction |
//! | [`sse`] | The SSE holiday list page ([`sse::parse_list`]) and holiday notices ([`sse::parse_notice`]) |
//! | [`szse`] | The SZSE month calendar answer ([`szse::parse_month`]) |
//! | [`validate`] | Checks V1–V6 of a parsed notice, the SZSE cross-check (V7), the difference to the applied version (V8, V9) and the apply decision |
//! | [`cache`] | [`cache::CalendarCache`]: the snapshot a consumer keeps on disk, and [`cache::merge_with_fallback`] with the holiday file |
//!
//! Every function here is pure (no IO, no clock) except the files of [`cache`]. Fetching,
//! storage and distribution live in the services.
//!
//! # Snapshot
//!
//! ```json
//! { "market": "cna", "version": 3, "sha256": "sha256:…", "years": [2025, 2026],
//!   "holidays": ["2025-01-01", "…", "2026-10-07"], "provisional": ["2027-01-01"],
//!   "overrides": [], "as_of_us": 1793930112000000 }
//! ```
//!
//! | Field | Meaning |
//! |---|---|
//! | `market` | Always `cna` |
//! | `version` | Raised by one on every change of the effective calendar |
//! | `sha256` | [`sha256_of`] `holidays` and `provisional`: `sha256:` and 64 lowercase hex digits |
//! | `years` | Years with an applied version; a consumer treats other years as not covered |
//! | `holidays` | Weekday closures, ascending, emergency changes already applied |
//! | `provisional` | 1 January of a year without an applied version when it is a weekday; consumers treat it as a holiday |
//! | `overrides` | Emergency changes in force, for display only |
//! | `as_of_us` | When the snapshot was built (UTC unix microseconds) |
//!
//! Dates are `YYYY-MM-DD` strings ([`ymd`]). A reader ignores fields it does not know.

pub mod cache;
pub mod sse;
pub mod szse;
pub mod text;
pub mod validate;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use chrono::{Datelike, NaiveDate};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::calendar::HolidayCalendar;
use super::Market;

/// Market literal of the A-share calendar.
pub const CALENDAR_MARKET: &str = "cna";
/// Upper bound of each list of a snapshot (`years`, `holidays`, `provisional`, `overrides`).
pub const MAX_SNAPSHOT_ITEMS: usize = 1_000;
/// Prefix of every content hash.
pub const SHA256_PREFIX: &str = "sha256:";

/// Why an exchange page could not be turned into calendar data.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ParseError {
    /// The page was read but holds none of the expected titles, sections or fields.
    #[error("layout changed: {0}")]
    LayoutChanged(String),
    /// The page has the expected shape but its content is malformed.
    #[error("invalid content: {0}")]
    Invalid(String),
}

/// Where a version of a year came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RevisionSource {
    /// Parsed from the SSE annual notice
    Sse,
    /// Imported by an administrator
    Import,
    /// Imported from the holiday file
    File,
}

impl RevisionSource {
    /// Stored literal: `sse`, `import`, `file`.
    pub const fn as_str(self) -> &'static str {
        match self {
            RevisionSource::Sse => "sse",
            RevisionSource::Import => "import",
            RevisionSource::File => "file",
        }
    }

    /// Parse a stored literal.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "sse" => Some(RevisionSource::Sse),
            "import" => Some(RevisionSource::Import),
            "file" => Some(RevisionSource::File),
            _ => None,
        }
    }
}

/// Serde format of a date: `YYYY-MM-DD`.
pub mod ymd {
    use chrono::NaiveDate;
    use serde::{Deserialize, Deserializer, Serializer};

    /// The `chrono` format string.
    pub const FORMAT: &str = "%Y-%m-%d";

    /// Serializes as `YYYY-MM-DD`.
    pub fn serialize<S: Serializer>(d: &NaiveDate, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(&d.format(FORMAT))
    }

    /// Deserializes `YYYY-MM-DD`.
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<NaiveDate, D::Error> {
        let s = String::deserialize(d)?;
        parse(&s).map_err(serde::de::Error::custom)
    }

    /// Parses `YYYY-MM-DD`.
    pub fn parse(s: &str) -> Result<NaiveDate, String> {
        let s = s.trim();
        NaiveDate::parse_from_str(s, FORMAT).map_err(|e| format!("invalid date {s:?} (expected YYYY-MM-DD): {e}"))
    }

    /// Serde format of a list of dates: an array of `YYYY-MM-DD` strings.
    pub mod vec {
        use chrono::NaiveDate;
        use serde::{Deserialize, Deserializer, Serializer};

        /// Serializes as an array of `YYYY-MM-DD` strings.
        pub fn serialize<S: Serializer>(v: &[NaiveDate], s: S) -> Result<S::Ok, S::Error> {
            s.collect_seq(v.iter().map(|d| d.format(super::FORMAT).to_string()))
        }

        /// Deserializes an array of `YYYY-MM-DD` strings.
        pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<NaiveDate>, D::Error> {
            let items = Vec::<String>::deserialize(d)?;
            items
                .iter()
                .map(|s| super::parse(s))
                .collect::<Result<Vec<_>, _>>()
                .map_err(serde::de::Error::custom)
        }
    }

    /// Serde format of an optional date: `YYYY-MM-DD` or `null`; use it with
    /// `#[serde(default, skip_serializing_if = "Option::is_none", with = "ymd::option")]`.
    pub mod option {
        use chrono::NaiveDate;
        use serde::{Deserialize, Deserializer, Serializer};

        /// Serializes as `YYYY-MM-DD`, or `null` when absent.
        pub fn serialize<S: Serializer>(v: &Option<NaiveDate>, s: S) -> Result<S::Ok, S::Error> {
            match v {
                Some(d) => s.collect_str(&d.format(super::FORMAT)),
                None => s.serialize_none(),
            }
        }

        /// Deserializes `YYYY-MM-DD` or `null`.
        pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<NaiveDate>, D::Error> {
            Option::<String>::deserialize(d)?
                .map(|s| super::parse(&s))
                .transpose()
                .map_err(serde::de::Error::custom)
        }
    }
}

/// An emergency change in force: one day closed or reopened by an administrator.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverrideView {
    /// Identifier (the creation time in UTC unix microseconds)
    pub id: i64,
    /// The day
    #[serde(with = "ymd")]
    pub date: NaiveDate,
    /// `true` closes the day, `false` reopens a holiday
    pub closed: bool,
    /// Why
    pub reason: String,
    /// Who
    pub actor: String,
    /// When (UTC unix microseconds)
    pub created_us: i64,
}

/// The effective A-share calendar as kunlun-quote serves it (see the module documentation).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalendarSnapshot {
    /// Always [`CALENDAR_MARKET`]
    pub market: String,
    /// Calendar version, raised by one on every change
    pub version: u64,
    /// [`sha256_of`] `holidays` and `provisional`
    pub sha256: String,
    /// Years with an applied version, ascending
    pub years: Vec<i32>,
    /// Weekday closures, ascending
    #[serde(with = "ymd::vec")]
    pub holidays: Vec<NaiveDate>,
    /// Provisional closures (1 January of a year without an applied version), ascending
    #[serde(default, with = "ymd::vec")]
    pub provisional: Vec<NaiveDate>,
    /// Emergency changes in force, for display
    #[serde(default)]
    pub overrides: Vec<OverrideView>,
    /// When the snapshot was built (UTC unix microseconds)
    pub as_of_us: i64,
}

impl CalendarSnapshot {
    /// Check the snapshot: the market, ascending lists without duplicates, the size limits, the
    /// form of `sha256` and that it matches `holidays` and `provisional`.
    pub fn validate(&self) -> Result<(), String> {
        if self.market != CALENDAR_MARKET {
            return Err(format!("market {:?} is not {CALENDAR_MARKET:?}", self.market));
        }
        for (field, len) in [
            ("years", self.years.len()),
            ("holidays", self.holidays.len()),
            ("provisional", self.provisional.len()),
            ("overrides", self.overrides.len()),
        ] {
            if len > MAX_SNAPSHOT_ITEMS {
                return Err(format!("{field} has {len} entries (at most {MAX_SNAPSHOT_ITEMS})"));
            }
        }
        if let Some(w) = self.years.windows(2).find(|w| w[0] >= w[1]) {
            return Err(format!("years are not strictly ascending at {} and {}", w[0], w[1]));
        }
        for (field, dates) in [("holidays", &self.holidays), ("provisional", &self.provisional)] {
            if let Some(w) = dates.windows(2).find(|w| w[0] >= w[1]) {
                return Err(format!("{field} are not strictly ascending at {} and {}", w[0], w[1]));
            }
        }
        if !is_sha256(&self.sha256) {
            return Err(format!(
                "sha256 {:?} is not {SHA256_PREFIX} and 64 lowercase hex digits",
                self.sha256
            ));
        }
        let expected = sha256_of(&self.holidays, &self.provisional);
        if self.sha256 != expected {
            return Err(format!("sha256 {} does not match the dates ({expected})", self.sha256));
        }
        Ok(())
    }

    /// The calendar consumers check trading days against: `holidays` and `provisional`.
    pub fn to_holiday_calendar(&self) -> HolidayCalendar {
        let mut cal = HolidayCalendar::new();
        for d in self.holidays.iter().chain(&self.provisional) {
            cal.add_holiday(Market::CnA, *d);
        }
        cal
    }

    /// Whether the year has an applied version.
    pub fn covers(&self, year: i32) -> bool {
        self.years.contains(&year)
    }

    /// The snapshot in the holiday file format (one `YYYY-MM-DD` per line, `#` comments),
    /// grouped by year, with a header naming `origin`, the version and the `sha256`; provisional
    /// dates are marked by a comment and read as holidays.
    pub fn generated_text(&self, origin: &str) -> String {
        let as_of = chrono::DateTime::<chrono::Utc>::from_timestamp_micros(self.as_of_us).map_or_else(
            || self.as_of_us.to_string(),
            |t| t.format("%Y-%m-%dT%H:%M:%SZ").to_string(),
        );
        let years = self.years.iter().map(i32::to_string).collect::<Vec<_>>().join(", ");
        let mut out = String::new();
        out.push_str(
            "# A-share exchange holidays from the kunlun-quote trading calendar. Generated automatically; do not edit by hand.\n"
        );
        let _ = writeln!(
            out,
            "# origin: {origin}  version: {}  sha256: {}  as of: {as_of}  years with an applied version: [{years}]",
            self.version, self.sha256
        );
        out.push_str(
            "# One YYYY-MM-DD per line, the holiday file format; \"provisional\" marks 1 January of a year without an applied version.\n"
        );
        let provisional: BTreeSet<NaiveDate> = self.provisional.iter().copied().collect();
        let all: BTreeSet<NaiveDate> = self.holidays.iter().chain(&self.provisional).copied().collect();
        let mut year = None;
        for d in all {
            if year != Some(d.year()) {
                year = Some(d.year());
                let _ = write!(out, "\n# {}\n", d.year());
            }
            if provisional.contains(&d) {
                let _ = writeln!(out, "{}  # provisional", d.format(ymd::FORMAT));
            } else {
                let _ = writeln!(out, "{}", d.format(ymd::FORMAT));
            }
        }
        out
    }
}

/// Whether the day is Monday to Friday.
pub fn is_weekday(date: NaiveDate) -> bool {
    date.weekday().number_from_monday() <= 5
}

/// The effective calendar: the union of the applied years, with the emergency changes in force
/// applied (for one day the latest change by `created_us`, then `id`, wins: closed adds the day,
/// reopened removes it), plus the provisional days.
///
/// A provisional day is 1 January of a year in `provisional_years` that has no applied version,
/// when it is a weekday, unless it is already a holiday or an emergency change reopened it.
/// Returns `(holidays, provisional)`, both ascending.
pub fn effective(
    applied: &BTreeMap<i32, BTreeSet<NaiveDate>>,
    overrides: &[OverrideView],
    provisional_years: &[i32],
) -> (Vec<NaiveDate>, Vec<NaiveDate>) {
    let mut holidays: BTreeSet<NaiveDate> = applied.values().flatten().copied().collect();
    let mut ordered: Vec<&OverrideView> = overrides.iter().collect();
    ordered.sort_by_key(|o| (o.created_us, o.id));
    let mut latest: BTreeMap<NaiveDate, bool> = BTreeMap::new();
    for o in ordered {
        latest.insert(o.date, o.closed);
    }
    for (date, closed) in &latest {
        if *closed {
            holidays.insert(*date);
        } else {
            holidays.remove(date);
        }
    }
    let mut provisional = BTreeSet::new();
    for year in provisional_years {
        if applied.contains_key(year) {
            continue;
        }
        let Some(new_year) = NaiveDate::from_ymd_opt(*year, 1, 1) else {
            continue;
        };
        if is_weekday(new_year) && !holidays.contains(&new_year) && latest.get(&new_year) != Some(&false) {
            provisional.insert(new_year);
        }
    }
    (holidays.into_iter().collect(), provisional.into_iter().collect())
}

/// Content hash of a calendar: every distinct date in ascending order, one per line as
/// `YYYY-MM-DD\n`, provisional dates prefixed with `p `; the SHA-256 of that text as `sha256:`
/// and 64 lowercase hex digits. The order of the inputs does not matter.
pub fn sha256_of(holidays: &[NaiveDate], provisional: &[NaiveDate]) -> String {
    let mut lines: BTreeSet<(NaiveDate, bool)> = BTreeSet::new();
    lines.extend(holidays.iter().map(|d| (*d, false)));
    lines.extend(provisional.iter().map(|d| (*d, true)));
    let mut text = String::with_capacity(lines.len() * 13);
    for (date, is_provisional) in lines {
        if is_provisional {
            text.push_str("p ");
        }
        let _ = writeln!(text, "{}", date.format(ymd::FORMAT));
    }
    content_sha256(text.as_bytes())
}

/// SHA-256 of raw content as `sha256:` and 64 lowercase hex digits.
pub fn content_sha256(bytes: &[u8]) -> String {
    format!("{SHA256_PREFIX}{}", hex::encode(Sha256::digest(bytes)))
}

/// Whether `s` is `sha256:` and 64 lowercase hex digits.
pub fn is_sha256(s: &str) -> bool {
    s.strip_prefix(SHA256_PREFIX)
        .is_some_and(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::market::TradingCalendar;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    fn set(dates: &[NaiveDate]) -> BTreeSet<NaiveDate> {
        dates.iter().copied().collect()
    }

    fn ov(id: i64, date: NaiveDate, closed: bool) -> OverrideView {
        OverrideView {
            id,
            date,
            closed,
            reason: "typhoon".into(),
            actor: "admin".into(),
            created_us: id,
        }
    }

    fn snapshot() -> CalendarSnapshot {
        let holidays = vec![d(2025, 1, 1), d(2026, 1, 1), d(2026, 10, 7)];
        let provisional = vec![d(2027, 1, 1)];
        CalendarSnapshot {
            market: "cna".into(),
            version: 3,
            sha256: sha256_of(&holidays, &provisional),
            years: vec![2025, 2026],
            holidays,
            provisional,
            overrides: vec![],
            as_of_us: 1_793_930_112_000_000,
        }
    }

    #[test]
    fn effective_applies_overrides_and_provisional_days() {
        let mut applied = BTreeMap::new();
        applied.insert(2026, set(&[d(2026, 1, 1), d(2026, 1, 2), d(2026, 10, 7)]));
        let overrides = [ov(1, d(2026, 7, 21), true), ov(2, d(2026, 10, 7), false)];
        let (holidays, provisional) = effective(&applied, &overrides, &[2026, 2027, 2028]);
        assert_eq!(holidays, vec![d(2026, 1, 1), d(2026, 1, 2), d(2026, 7, 21)]);
        // 2027-01-01 is a Friday; 2028-01-01 is a Saturday; 2026 has an applied version.
        assert_eq!(provisional, vec![d(2027, 1, 1)]);
    }

    #[test]
    fn effective_latest_override_of_a_day_wins() {
        let applied = BTreeMap::new();
        let close_then_reopen = [ov(2, d(2026, 7, 21), false), ov(1, d(2026, 7, 21), true)];
        assert!(effective(&applied, &close_then_reopen, &[]).0.is_empty());
        let reopen_then_close = [ov(1, d(2026, 7, 21), false), ov(2, d(2026, 7, 21), true)];
        assert_eq!(effective(&applied, &reopen_then_close, &[]).0, vec![d(2026, 7, 21)]);
    }

    #[test]
    fn effective_provisional_day_yields_to_overrides() {
        let applied = BTreeMap::new();
        let reopened = [ov(1, d(2027, 1, 1), false)];
        assert_eq!(effective(&applied, &reopened, &[2027]), (vec![], vec![]));
        let closed = [ov(1, d(2027, 1, 1), true)];
        assert_eq!(effective(&applied, &closed, &[2027]), (vec![d(2027, 1, 1)], vec![]));
    }

    #[test]
    fn sha256_ignores_order_and_marks_provisional_days() {
        let a = sha256_of(&[d(2026, 1, 1), d(2026, 1, 2)], &[d(2027, 1, 1)]);
        let b = sha256_of(&[d(2026, 1, 2), d(2026, 1, 1)], &[d(2027, 1, 1)]);
        assert_eq!(a, b);
        assert!(is_sha256(&a));
        let as_holiday = sha256_of(&[d(2026, 1, 1), d(2026, 1, 2), d(2027, 1, 1)], &[]);
        assert_ne!(a, as_holiday);
        assert_ne!(a, sha256_of(&[d(2026, 1, 1), d(2026, 1, 2)], &[]));
        // The hashed text is "2026-01-01\n2026-01-02\np 2027-01-01\n".
        assert_eq!(a, content_sha256(b"2026-01-01\n2026-01-02\np 2027-01-01\n"));
    }

    #[test]
    fn snapshot_json_has_the_documented_shape() {
        let s = snapshot();
        let json = serde_json::to_string(&s).unwrap();
        let expected = format!(
            "{{\"market\":\"cna\",\"version\":3,\"sha256\":\"{}\",\"years\":[2025,2026],\
             \"holidays\":[\"2025-01-01\",\"2026-01-01\",\"2026-10-07\"],\"provisional\":[\"2027-01-01\"],\
             \"overrides\":[],\"as_of_us\":1793930112000000}}",
            s.sha256
        );
        assert_eq!(json, expected);
        assert_eq!(serde_json::from_str::<CalendarSnapshot>(&json).unwrap(), s);
        s.validate().unwrap();
    }

    #[test]
    fn snapshot_json_skips_unknown_fields_and_defaults_optional_lists() {
        let s = snapshot();
        let json = format!(
            "{{\"market\":\"cna\",\"version\":3,\"sha256\":\"{}\",\"years\":[2025],\"holidays\":[\"2026-01-01\"],\
             \"as_of_us\":1,\"source\":\"sse\",\"extra\":{{\"a\":1}}}}",
            s.sha256
        );
        let back: CalendarSnapshot = serde_json::from_str(&json).unwrap();
        assert!(back.provisional.is_empty());
        assert!(back.overrides.is_empty());
        assert!(serde_json::from_str::<CalendarSnapshot>(
            r#"{"market":"cna","version":1,"sha256":"x","years":[],"holidays":["2026/01/01"],"as_of_us":0}"#
        )
        .is_err());
        let with_override = CalendarSnapshot {
            overrides: vec![ov(7, d(2026, 7, 21), true)],
            ..s
        };
        let json = serde_json::to_string(&with_override).unwrap();
        assert!(json.contains(r#""overrides":[{"id":7,"date":"2026-07-21","closed":true,"reason":"typhoon","actor":"admin","created_us":7}]"#));
        assert_eq!(serde_json::from_str::<CalendarSnapshot>(&json).unwrap(), with_override);
    }

    #[test]
    fn snapshot_validate_rejects_bad_snapshots() {
        let good = snapshot();
        good.validate().unwrap();
        let bad = [
            CalendarSnapshot {
                market: "fx".into(),
                ..good.clone()
            },
            CalendarSnapshot {
                years: vec![2026, 2025],
                ..good.clone()
            },
            CalendarSnapshot {
                holidays: vec![d(2026, 1, 1), d(2026, 1, 1)],
                ..good.clone()
            },
            CalendarSnapshot {
                holidays: vec![d(2026, 1, 2), d(2026, 1, 1)],
                ..good.clone()
            },
            CalendarSnapshot {
                sha256: "sha256:abc".into(),
                ..good.clone()
            },
            CalendarSnapshot {
                sha256: good.sha256.to_uppercase().replace("SHA256:", "sha256:"),
                ..good.clone()
            },
            CalendarSnapshot {
                sha256: sha256_of(&good.holidays, &[]),
                ..good.clone()
            },
            CalendarSnapshot {
                years: (0..1001).collect(),
                ..good.clone()
            },
        ];
        for (i, s) in bad.iter().enumerate() {
            assert!(s.validate().is_err(), "case {i} passed");
        }
    }

    #[test]
    fn snapshot_holiday_calendar_includes_provisional_days() {
        let s = snapshot();
        let cal = s.to_holiday_calendar();
        assert!(!cal.is_trading_day(Market::CnA, d(2026, 10, 7)));
        assert!(!cal.is_trading_day(Market::CnA, d(2027, 1, 1)));
        assert!(cal.is_trading_day(Market::CnA, d(2026, 10, 8)));
        assert!(cal.is_trading_day(Market::Fx, d(2027, 1, 1)));
        assert!(s.covers(2026));
        assert!(!s.covers(2027));
    }

    #[test]
    fn generated_text_reads_back_as_the_holiday_file_format() {
        let s = snapshot();
        let text = s.generated_text("kunlun-quote");
        assert!(text.contains("do not edit by hand"));
        assert!(text.contains(&s.sha256));
        assert!(text.contains("version: 3"));
        assert!(text.contains("origin: kunlun-quote"));
        assert!(text.contains("\n# 2027\n2027-01-01  # provisional\n"));
        let mut cal = HolidayCalendar::new();
        assert_eq!(cal.parse_into(Market::CnA, &text).unwrap(), 4);
        assert!(!cal.is_trading_day(Market::CnA, d(2027, 1, 1)));
        assert!(!cal.is_trading_day(Market::CnA, d(2025, 1, 1)));
    }

    #[test]
    fn optional_dates_read_and_write_as_text_or_null() {
        #[derive(Debug, PartialEq, Serialize, Deserialize)]
        struct Row {
            #[serde(default, skip_serializing_if = "Option::is_none", with = "ymd::option")]
            day: Option<NaiveDate>,
        }
        let row = Row {
            day: Some(d(2024, 12, 23)),
        };
        assert_eq!(serde_json::to_string(&row).unwrap(), r#"{"day":"2024-12-23"}"#);
        assert_eq!(serde_json::from_str::<Row>(r#"{"day":"2024-12-23"}"#).unwrap(), row);
        assert_eq!(serde_json::to_string(&Row { day: None }).unwrap(), "{}");
        assert_eq!(serde_json::from_str::<Row>("{}").unwrap(), Row { day: None });
        assert_eq!(
            serde_json::from_str::<Row>(r#"{"day":null}"#).unwrap(),
            Row { day: None }
        );
        assert!(serde_json::from_str::<Row>(r#"{"day":"20241223"}"#).is_err());
    }

    #[test]
    fn revision_source_literals() {
        for s in [RevisionSource::Sse, RevisionSource::Import, RevisionSource::File] {
            assert_eq!(RevisionSource::parse(s.as_str()), Some(s));
            assert_eq!(serde_json::to_string(&s).unwrap(), format!("\"{}\"", s.as_str()));
        }
        assert_eq!(RevisionSource::parse("SSE"), None);
    }
}
