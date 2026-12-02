//! The SZSE (Shenzhen Stock Exchange) month calendar, the independent source the SSE holidays
//! are checked against day by day.
//!
//! `…/api/report/exchange/onepersistenthour/monthList?month=YYYY-MM` answers JSON:
//!
//! ```json
//! {"data":[{"zrxh":5,"jybz":"0","jyrq":"2026-10-01"}, …, {"zrxh":7,"jybz":"0","jyrq":"2026-10-31"}],
//!  "nowdate":"2026-11-06"}
//! ```
//!
//! | Field | Meaning |
//! |---|---|
//! | `data` | One record per day of the month; an empty array while the month is not published |
//! | `jyrq` | The day, `YYYY-MM-DD` |
//! | `jybz` | `"1"` trading day, `"0"` no trading (weekends included) |
//! | `zrxh` | Day of the week, Sunday = 1 (not read) |
//! | `nowdate` | The server's date (not read) |
//!
//! [`parse_month`] accepts a month only when every day of it appears exactly once; anything else
//! is [`ParseError::Invalid`].

use std::collections::BTreeSet;

use chrono::{Datelike, NaiveDate};
use serde_json::Value;

use super::{is_weekday, ParseError};

/// One parsed month.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SzseMonth {
    /// Every day of the month with whether it is a trading day, ascending
    Published(Vec<(NaiveDate, bool)>),
    /// The exchange has not published the month yet (`data` is empty)
    Unpublished,
}

/// What the SZSE side of a year's cross-check holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SzseYear {
    /// The twelve months were answered
    Fetched(Vec<SzseMonth>),
    /// A month could not be fetched or parsed
    Unavailable,
    /// The cross-check was not attempted
    Skipped,
}

/// Parse the answer for `year`-`month`.
pub fn parse_month(year: i32, month: u32, json: &str) -> Result<SzseMonth, ParseError> {
    let first = NaiveDate::from_ymd_opt(year, month, 1)
        .ok_or_else(|| ParseError::Invalid(format!("{year}-{month:02} is not a month")))?;
    let root: Value = serde_json::from_str(json).map_err(|e| ParseError::Invalid(format!("not JSON: {e}")))?;
    let data = root
        .get("data")
        .and_then(Value::as_array)
        .ok_or_else(|| ParseError::Invalid("no data array".into()))?;
    if data.is_empty() {
        return Ok(SzseMonth::Unpublished);
    }
    let mut days = Vec::with_capacity(data.len());
    let mut seen = BTreeSet::new();
    for (i, item) in data.iter().enumerate() {
        let date = item
            .get("jyrq")
            .and_then(Value::as_str)
            .and_then(|s| NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d").ok())
            .ok_or_else(|| ParseError::Invalid(format!("record {i} has no jyrq date")))?;
        if date.year() != year || date.month() != month {
            return Err(ParseError::Invalid(format!(
                "record {i} is {date}, not in {year}-{month:02}"
            )));
        }
        let trading = match item.get("jybz") {
            Some(Value::String(s)) if s == "1" => true,
            Some(Value::String(s)) if s == "0" => false,
            Some(Value::Number(n)) if n.as_u64() == Some(1) => true,
            Some(Value::Number(n)) if n.as_u64() == Some(0) => false,
            _ => {
                return Err(ParseError::Invalid(format!("record {i} ({date}) has no jybz 0 or 1")));
            }
        };
        if !seen.insert(date) {
            return Err(ParseError::Invalid(format!("{date} appears twice")));
        }
        days.push((date, trading));
    }
    let month_days = first.iter_days().take_while(|d| d.month() == month).count();
    if days.len() != month_days {
        return Err(ParseError::Invalid(format!(
            "{} records for the {month_days} days of {year}-{month:02}",
            days.len()
        )));
    }
    days.sort();
    Ok(SzseMonth::Published(days))
}

/// The weekdays without trading in the published months.
pub fn weekday_closures(months: &[SzseMonth]) -> BTreeSet<NaiveDate> {
    published_days(months)
        .filter(|(d, trading)| !trading && is_weekday(*d))
        .map(|(d, _)| d)
        .collect()
}

/// Compare SSE holidays with the published months, over the days those months cover: the
/// holidays SZSE trades on, and the SZSE weekday closures that are not SSE holidays.
pub fn compare(sse: &BTreeSet<NaiveDate>, months: &[SzseMonth]) -> (Vec<NaiveDate>, Vec<NaiveDate>) {
    let covered: BTreeSet<NaiveDate> = published_days(months).map(|(d, _)| d).collect();
    let closed = weekday_closures(months);
    let only_sse = sse
        .iter()
        .filter(|d| covered.contains(d) && !closed.contains(d))
        .copied()
        .collect();
    let only_szse = closed.difference(sse).copied().collect();
    (only_sse, only_szse)
}

/// Distinct months the published entries cover, as `(year, month)`.
pub fn published_months(months: &[SzseMonth]) -> BTreeSet<(i32, u32)> {
    published_days(months).map(|(d, _)| (d.year(), d.month())).collect()
}

fn published_days(months: &[SzseMonth]) -> impl Iterator<Item = (NaiveDate, bool)> + '_ {
    months
        .iter()
        .filter_map(|m| match m {
            SzseMonth::Published(days) => Some(days),
            SzseMonth::Unpublished => None,
        })
        .flatten()
        .copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    const OCT_2026: &str = include_str!("fixtures/szse_2026-10.json");
    const JAN_2027: &str = include_str!("fixtures/szse_2027-01.json");

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    #[test]
    fn october_2026_has_31_days_and_the_national_day_closure() {
        let SzseMonth::Published(days) = parse_month(2026, 10, OCT_2026).unwrap() else {
            panic!("unpublished");
        };
        assert_eq!(days.len(), 31);
        for day in 1..=7 {
            assert!(!days[day - 1].1, "2026-10-0{day} trades");
        }
        assert!(days[7].1);
        assert!(!days[30].1, "2026-10-31 is a Saturday");
        let closures = weekday_closures(&[SzseMonth::Published(days)]);
        assert_eq!(
            closures.into_iter().collect::<Vec<_>>(),
            vec![
                d(2026, 10, 1),
                d(2026, 10, 2),
                d(2026, 10, 5),
                d(2026, 10, 6),
                d(2026, 10, 7)
            ]
        );
    }

    #[test]
    fn unpublished_month_is_an_empty_array() {
        assert_eq!(parse_month(2027, 1, JAN_2027).unwrap(), SzseMonth::Unpublished);
    }

    #[test]
    fn malformed_answers_are_invalid() {
        let cases = [
            ("not json", 2026, 10),
            (r#"{"nowdate":"2026-11-06"}"#, 2026, 10),
            (r#"{"data":{}}"#, 2026, 10),
            (r#"{"data":[{"jybz":"0"}]}"#, 2026, 10),
            (r#"{"data":[{"jyrq":"2026-10-01"}]}"#, 2026, 10),
            (r#"{"data":[{"jyrq":"2026-10-01","jybz":"2"}]}"#, 2026, 10),
            (r#"{"data":[{"jyrq":"2026-10-01","jybz":"0"}]}"#, 2026, 10),
            (OCT_2026, 2026, 11),
            (OCT_2026, 2026, 13),
        ];
        for (json, year, month) in cases {
            assert!(
                matches!(parse_month(year, month, json), Err(ParseError::Invalid(_))),
                "{json:.40} for {year}-{month} was accepted"
            );
        }
        let doubled = OCT_2026.replace("2026-10-02", "2026-10-01");
        assert!(matches!(parse_month(2026, 10, &doubled), Err(ParseError::Invalid(_))));
    }

    #[test]
    fn numeric_flags_are_read() {
        let json = OCT_2026
            .replace("\"jybz\":\"1\"", "\"jybz\":1")
            .replace("\"jybz\":\"0\"", "\"jybz\":0");
        assert_eq!(
            parse_month(2026, 10, &json).unwrap(),
            parse_month(2026, 10, OCT_2026).unwrap()
        );
    }

    #[test]
    fn compare_covers_only_the_published_days() {
        let oct = parse_month(2026, 10, OCT_2026).unwrap();
        let mut sse: BTreeSet<NaiveDate> = [1, 2, 5, 6, 7].into_iter().map(|day| d(2026, 10, day)).collect();
        sse.insert(d(2026, 9, 25));
        let months = [oct, SzseMonth::Unpublished];
        assert_eq!(compare(&sse, &months), (vec![], vec![]));
        sse.insert(d(2026, 10, 8));
        sse.remove(&d(2026, 10, 7));
        assert_eq!(compare(&sse, &months), (vec![d(2026, 10, 8)], vec![d(2026, 10, 7)]));
        assert_eq!(published_months(&months), BTreeSet::from([(2026, 10)]));
    }
}
