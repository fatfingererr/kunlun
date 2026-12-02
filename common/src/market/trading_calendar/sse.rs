//! The SSE (Shanghai Stock Exchange) holiday sources: the holiday list page and the holiday
//! notices.
//!
//! # List page
//!
//! The list page is server-rendered UTF-8 HTML, newest entry first, 15 entries per page:
//!
//! ```html
//! <dd>
//!     <span>2025-12-22</span>
//!     <a href="/disclosure/announcement/general/c/c_20251222_10802507.shtml"
//!        title="关于上海证券交易所2026年部分节假日休市安排的通知" target="_blank">关于…的通知</a>
//! </dd>
//! …
//! <script>createPageHTML('paging',6, 1,'s_list','shtml',84);</script>
//! ```
//!
//! [`parse_list`] keeps the links whose title mentions 休市 and classifies them
//! ([`classify_title`]):
//!
//! | Title | [`ListKind`] |
//! |---|---|
//! | `关于上海证券交易所YYYY年部分节假日休市安排的通知` | `AnnualNotice { year }`: the whole year, published in late December of the year before |
//! | `关于YYYY年<holiday>休市安排的公告` | `HolidayNotice { year, name }`: one holiday, restated before it |
//! | anything else | `Other` |
//!
//! An entry's date is the last `YYYY-MM-DD` in the text between the previous link and the entry's
//! link, else the `c_YYYYMMDD_` part of the link (which can be a few days before the listed date).
//! [`parse_paging`] reads the `createPageHTML` call: page count, current page, page file name and
//! extension, entry count.
//!
//! # Notice text
//!
//! One paragraph per holiday:
//!
//! ```text
//! （一）元旦：1月1日（星期四）至1月3日（星期六）休市，1月5日（星期一）起照常开市。另外，1月4日（星期日）为周末休市。
//! （二）春节：2月15日（星期日）至2月23日（星期一）休市，2月24日（星期二）起照常开市。另外，2月14日（星期六）、2月28日（星期六）为周末休市。
//! （一）元旦：1月1日（星期三）休市，1月2日（星期四）起照常开市。
//! ```
//!
//! [`parse_notice`] turns the text (HTML or plain, see [`super::text::html_to_text`]) into dates
//! written `M月D日`, each optionally preceded by `YYYY年` and followed by the stated weekday
//! `（星期X）`, and reads four kinds of statement:
//!
//! | Statement | Form | Result |
//! |---|---|---|
//! | Closed range | `DATE至DATE休市` | a new [`Section`] with every day of the range |
//! | Closed days | `DATE休市`, `DATE、DATE休市` | a new [`Section`] with those days |
//! | Reopening | `DATE起照常开市` | `reopen` of the latest section |
//! | Weekend closure | `DATE、DATE为周末休市` (any text up to `。` before `周末休市`) | `weekend` of the latest section |
//!
//! Year of a date: the explicit `YYYY年` when written; otherwise the notice year for the last day
//! of a closure, and for every other date of a section the year that puts it within six months of
//! that day (so `12月31日至1月2日` starts in the year before). The days of a closure split into
//! weekdays ([`ParsedNotice::weekdays`], the holidays) and weekend days; weekend days and the
//! stated weekend closures are kept in [`ParsedNotice::weekend_closures`] for the record only.
//! Every stated weekday is compared with the real one ([`ParsedNotice::weekday_mismatches`]) and a
//! weekday closed by two statements is listed in [`ParsedNotice::duplicates`]; judging them is
//! left to [`super::validate`].

use std::collections::{BTreeSet, HashSet};

use chrono::{Datelike, NaiveDate, Weekday};

use super::text;
use super::{is_weekday, ParseError};

/// Title prefix of an annual notice, before the year.
pub const ANNUAL_TITLE_PREFIX: &str = "关于上海证券交易所";
/// Title suffix of an annual notice, after the year.
pub const ANNUAL_TITLE_SUFFIX: &str = "年部分节假日休市安排的通知";
/// Title prefix of a single-holiday notice, before the year.
pub const HOLIDAY_TITLE_PREFIX: &str = "关于";
/// Title suffix of a single-holiday notice, after the holiday's name.
pub const HOLIDAY_TITLE_SUFFIX: &str = "休市安排的公告";
/// Longest closure range read from a notice (days, both ends included).
pub const MAX_RANGE_DAYS: i64 = 31;
/// Longest section label kept (characters).
pub const MAX_LABEL_CHARS: usize = 32;

const CLOSED: &str = "休市";
const WEEKEND_CLOSED: &str = "周末休市";

/// What a list entry announces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListKind {
    /// The annual notice of a year
    AnnualNotice {
        /// The year it covers
        year: i32,
    },
    /// The notice of one holiday
    HolidayNotice {
        /// The year of the holiday
        year: i32,
        /// The holiday's name as written (`春节`, `中秋节、国庆节`)
        name: String,
    },
    /// Another title mentioning 休市
    Other,
}

/// One entry of the list page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListEntry {
    /// The link as written in the page (site-relative)
    pub href: String,
    /// The title
    pub title: String,
    /// The listed date (see the module documentation)
    pub date: Option<NaiveDate>,
    /// What it announces
    pub kind: ListKind,
}

/// The paging call of the list page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListPaging {
    /// Number of pages
    pub pages: u32,
    /// The page this is (from 1)
    pub current: u32,
    /// File name of the page (`s_list`)
    pub name: String,
    /// File extension of the page (`shtml`)
    pub ext: String,
    /// Number of entries over all pages
    pub total: u32,
}

/// One closure statement of a notice with the statements that follow it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    /// The text before the closure on its line, without the enumeration and the colon
    /// (`元旦`, `国庆节、中秋节`)
    pub label: String,
    /// Every closed day, weekends included, ascending
    pub days: Vec<NaiveDate>,
    /// The stated reopening day
    pub reopen: Option<NaiveDate>,
    /// The days stated as weekend closures
    pub weekend: Vec<NaiveDate>,
}

impl Section {
    /// The last closed day.
    pub fn last_day(&self) -> NaiveDate {
        *self.days.last().expect("a section closes at least one day")
    }
}

/// A stated weekday that is not the real weekday of its date.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WeekdayMismatch {
    /// The date
    pub date: NaiveDate,
    /// The weekday written after it; `None` when none is written
    pub stated: Option<Weekday>,
    /// The real weekday
    pub actual: Weekday,
}

/// A parsed holiday notice (annual or single-holiday).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedNotice {
    /// The notice year
    pub year: i32,
    /// The closure statements in text order
    pub sections: Vec<Section>,
    /// The closed weekdays (the holidays)
    pub weekdays: BTreeSet<NaiveDate>,
    /// Weekend days inside closures and stated weekend closures (record only)
    pub weekend_closures: BTreeSet<NaiveDate>,
    /// Stated weekdays that do not match
    pub weekday_mismatches: Vec<WeekdayMismatch>,
    /// Weekdays closed by more than one statement
    pub duplicates: Vec<NaiveDate>,
}

/// Classify a list title (see the module documentation).
pub fn classify_title(title: &str) -> ListKind {
    let t: String = text::normalize(title).chars().filter(|c| !c.is_whitespace()).collect();
    if let Some((year, rest)) = t.strip_prefix(ANNUAL_TITLE_PREFIX).and_then(leading_year) {
        if rest == ANNUAL_TITLE_SUFFIX {
            return ListKind::AnnualNotice { year };
        }
    }
    if let Some((year, rest)) = t.strip_prefix(HOLIDAY_TITLE_PREFIX).and_then(leading_year) {
        let name = rest
            .strip_prefix('年')
            .and_then(|r| r.strip_suffix(HOLIDAY_TITLE_SUFFIX));
        if let Some(name) = name.filter(|n| !n.is_empty()) {
            return ListKind::HolidayNotice {
                year,
                name: name.to_string(),
            };
        }
    }
    ListKind::Other
}

/// The entries of the list page whose title mentions 休市, in page order, each link once.
///
/// [`ParseError::LayoutChanged`] when no entry is an annual or single-holiday notice.
pub fn parse_list(html: &str) -> Result<Vec<ListEntry>, ParseError> {
    let mut entries = Vec::new();
    let mut seen = HashSet::new();
    let mut prev_end = 0;
    for link in text::extract_links(html) {
        let gap = if link.start >= prev_end {
            &html[prev_end..link.start]
        } else {
            ""
        };
        prev_end = link.end;
        let mut chosen: Option<(String, ListKind)> = None;
        for candidate in [&link.title, &link.text] {
            if !candidate.contains(CLOSED) {
                continue;
            }
            let kind = classify_title(candidate);
            if chosen
                .as_ref()
                .is_none_or(|c| c.1 == ListKind::Other && kind != ListKind::Other)
            {
                chosen = Some((candidate.clone(), kind));
            }
        }
        let Some((title, kind)) = chosen else {
            continue;
        };
        if !seen.insert(link.href.clone()) {
            continue;
        }
        let date = last_iso_date(&text::html_to_text(gap)).or_else(|| href_date(&link.href));
        entries.push(ListEntry {
            href: link.href,
            title,
            date,
            kind,
        });
    }
    if entries.iter().all(|e| e.kind == ListKind::Other) {
        return Err(
            ParseError::LayoutChanged(
                format!("no link titled {ANNUAL_TITLE_PREFIX}YYYY{ANNUAL_TITLE_SUFFIX} or {HOLIDAY_TITLE_PREFIX}YYYY年…{HOLIDAY_TITLE_SUFFIX}")
            )
        );
    }
    Ok(entries)
}

/// The `createPageHTML(id, pages, current, name, ext, total)` call of the list page.
pub fn parse_paging(html: &str) -> Option<ListPaging> {
    let start = html.find("createPageHTML(")? + "createPageHTML(".len();
    let end = start + html[start..].find(')')?;
    let args: Vec<&str> = html[start..end]
        .split(',')
        .map(|a| a.trim().trim_matches(|c| c == '\'' || c == '"'))
        .collect();
    let [_, pages, current, name, ext, total] = args.as_slice() else {
        return None;
    };
    Some(ListPaging {
        pages: pages.parse().ok()?,
        current: current.parse().ok()?,
        name: (*name).to_string(),
        ext: (*ext).to_string(),
        total: total.parse().ok()?,
    })
}

/// Parse the text of a holiday notice of `year` (see the module documentation).
///
/// [`ParseError::LayoutChanged`] when the text holds no closure statement;
/// [`ParseError::Invalid`] for a date that does not exist, a range that ends before it starts or
/// one longer than [`MAX_RANGE_DAYS`].
pub fn parse_notice(year: i32, input: &str) -> Result<ParsedNotice, ParseError> {
    let plain = text::html_to_text(input);
    let chars: Vec<char> = plain.chars().collect();
    let tokens = date_tokens(&chars);
    let (raw_sections, loose_weekend) = statements(&chars, &tokens);
    if raw_sections.is_empty() {
        return Err(ParseError::LayoutChanged(
            "no closure statement (M月D日（星期X）…休市) in the notice".into(),
        ));
    }
    let mut notice = ParsedNotice {
        year,
        sections: Vec::with_capacity(raw_sections.len()),
        weekdays: BTreeSet::new(),
        weekend_closures: BTreeSet::new(),
        weekday_mismatches: Vec::new(),
        duplicates: Vec::new(),
    };
    for raw in raw_sections {
        let days = match &raw.closure {
            Closure::Range(a, b) => {
                let last = notice.stated(&tokens[*b], anchored(&tokens[*b], year)?);
                let first = notice.stated(&tokens[*a], relative(&tokens[*a], last)?);
                if first > last {
                    return Err(ParseError::Invalid(format!(
                        "the closure from {first} to {last} ends before it starts"
                    )));
                }
                if (last - first).num_days() >= MAX_RANGE_DAYS {
                    return Err(ParseError::Invalid(format!(
                        "the closure from {first} to {last} is longer than {MAX_RANGE_DAYS} days"
                    )));
                }
                first.iter_days().take_while(|d| *d <= last).collect::<Vec<_>>()
            }
            Closure::Days(list) => {
                let mut days = Vec::with_capacity(list.len());
                for t in list {
                    let date = anchored(&tokens[*t], year)?;
                    days.push(notice.stated(&tokens[*t], date));
                }
                days.sort();
                days
            }
        };
        let anchor = *days.last().expect("a closure has at least one day");
        let reopen = match raw.reopen {
            Some(t) => Some(notice.stated(&tokens[t], relative(&tokens[t], anchor)?)),
            None => None,
        };
        let mut weekend = Vec::with_capacity(raw.weekend.len());
        for t in &raw.weekend {
            let date = notice.stated(&tokens[*t], relative(&tokens[*t], anchor)?);
            weekend.push(date);
            notice.weekend_closures.insert(date);
        }
        for d in &days {
            if !is_weekday(*d) {
                notice.weekend_closures.insert(*d);
            } else if !notice.weekdays.insert(*d) {
                notice.duplicates.push(*d);
            }
        }
        notice.sections.push(Section {
            label: raw.label,
            days,
            reopen,
            weekend,
        });
    }
    for t in loose_weekend {
        let date = notice.stated(&tokens[t], anchored(&tokens[t], year)?);
        notice.weekend_closures.insert(date);
    }
    Ok(notice)
}

impl ParsedNotice {
    /// Record a mismatch between the stated weekday of `token` and the real one of `date`;
    /// returns `date`.
    fn stated(&mut self, token: &Token, date: NaiveDate) -> NaiveDate {
        if token.weekday != Some(date.weekday()) {
            self.weekday_mismatches.push(WeekdayMismatch {
                date,
                stated: token.weekday,
                actual: date.weekday(),
            });
        }
        date
    }

    /// Every day the sections close, weekends included.
    pub fn closed_days(&self) -> BTreeSet<NaiveDate> {
        self.sections.iter().flat_map(|s| s.days.iter().copied()).collect()
    }
}

/// A date written in the text.
#[derive(Debug, Clone, Copy)]
struct Token {
    start: usize,
    end: usize,
    year: Option<i32>,
    month: u32,
    day: u32,
    weekday: Option<Weekday>,
}

enum Closure {
    Range(usize, usize),
    Days(Vec<usize>),
}

struct RawSection {
    label: String,
    closure: Closure,
    reopen: Option<usize>,
    weekend: Vec<usize>,
}

/// Every date of the text, in order.
fn date_tokens(chars: &[char]) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i].is_ascii_digit() && (i == 0 || !chars[i - 1].is_ascii_digit()) {
            if let Some(t) = token_at(chars, i) {
                i = t.end;
                tokens.push(t);
                continue;
            }
        }
        i += 1;
    }
    tokens
}

/// The date written at `i`: `[YYYY年]M月D日[（星期X）]`.
fn token_at(chars: &[char], i: usize) -> Option<Token> {
    let mut j = i;
    let mut year = None;
    if let Some((y, k, 4)) = number(chars, j) {
        let k = skip_ws(chars, k);
        if chars.get(k) == Some(&'年') {
            year = Some(y as i32);
            j = skip_ws(chars, k + 1);
        }
    }
    let (month, k, _) = number(chars, j).filter(|n| n.2 <= 2)?;
    let k = skip_ws(chars, k);
    if chars.get(k) != Some(&'月') {
        return None;
    }
    let (day, k, _) = number(chars, skip_ws(chars, k + 1)).filter(|n| n.2 <= 2)?;
    let k = skip_ws(chars, k);
    if !matches!(chars.get(k), Some('日' | '号')) {
        return None;
    }
    let mut end = k + 1;
    let weekday = stated_weekday(chars, end).map(|(w, e)| {
        end = e;
        w
    });
    Some(Token {
        start: i,
        end,
        year,
        month,
        day,
        weekday,
    })
}

/// The digits at `i`: `(value, index after them, digit count)`.
fn number(chars: &[char], i: usize) -> Option<(u32, usize, usize)> {
    let mut value: u32 = 0;
    let mut j = i;
    while let Some(digit) = chars.get(j).and_then(|c| c.to_digit(10)) {
        value = value.checked_mul(10)?.checked_add(digit)?;
        j += 1;
    }
    (j > i).then_some((value, j, j - i))
}

/// `（星期X）` (also `(周X)`) at `i`: the weekday and the index after the closing parenthesis.
fn stated_weekday(chars: &[char], i: usize) -> Option<(Weekday, usize)> {
    let mut m = skip_ws(chars, i);
    if !matches!(chars.get(m), Some('（' | '(')) {
        return None;
    }
    m = skip_ws(chars, m + 1);
    if starts_with(chars, m, "星期") {
        m += 2;
    } else if starts_with(chars, m, "周") {
        m += 1;
    } else {
        return None;
    }
    let weekday = match chars.get(m)? {
        '一' => Weekday::Mon,
        '二' => Weekday::Tue,
        '三' => Weekday::Wed,
        '四' => Weekday::Thu,
        '五' => Weekday::Fri,
        '六' => Weekday::Sat,
        '日' | '天' => Weekday::Sun,
        _ => {
            return None;
        }
    };
    m = skip_ws(chars, m + 1);
    matches!(chars.get(m), Some('）' | ')')).then_some((weekday, m + 1))
}

/// Group the dates into closure statements with their reopening and weekend statements; the
/// second value holds weekend closures stated before any closure.
fn statements(chars: &[char], tokens: &[Token]) -> (Vec<RawSection>, Vec<usize>) {
    let mut sections: Vec<RawSection> = Vec::new();
    let mut loose_weekend = Vec::new();
    let mut k = 0;
    while k < tokens.len() {
        let after = skip_ws(chars, tokens[k].end);
        if matches!(chars.get(after), Some('至' | '到')) {
            let next = skip_ws(chars, after + 1);
            match tokens.get(k + 1).filter(|t| t.start == next) {
                Some(end) => {
                    if starts_with(chars, skip_ws(chars, end.end), CLOSED) {
                        sections.push(RawSection {
                            label: label_before(chars, tokens[k].start),
                            closure: Closure::Range(k, k + 1),
                            reopen: None,
                            weekend: Vec::new(),
                        });
                    }
                    k += 2;
                }
                None => {
                    k += 1;
                }
            }
            continue;
        }
        let mut last = k;
        while let Some(next) = tokens.get(last + 1) {
            let sep = skip_ws(chars, tokens[last].end);
            if matches!(chars.get(sep), Some('、' | '和' | '及')) && skip_ws(chars, sep + 1) == next.start {
                last += 1;
            } else {
                break;
            }
        }
        let after = skip_ws(chars, tokens[last].end);
        let list: Vec<usize> = (k..=last).collect();
        if starts_with(chars, after, CLOSED) {
            sections.push(RawSection {
                label: label_before(chars, tokens[k].start),
                closure: Closure::Days(list),
                reopen: None,
                weekend: Vec::new(),
            });
        } else if is_reopen(chars, after) {
            if let Some(s) = sections.last_mut().filter(|s| s.reopen.is_none()) {
                s.reopen = Some(last);
            }
        } else if weekend_follows(chars, after, tokens.get(last + 1).map(|t| t.start)) {
            match sections.last_mut() {
                Some(s) => s.weekend.extend(list),
                None => loose_weekend.extend(list),
            }
        }
        k = last + 1;
    }
    (sections, loose_weekend)
}

/// `起照常开市`, `照常开市`, `起开市` or `开市` at `i`.
fn is_reopen(chars: &[char], i: usize) -> bool {
    let m = if chars.get(i) == Some(&'起') {
        skip_ws(chars, i + 1)
    } else {
        i
    };
    let m = if starts_with(chars, m, "照常") {
        skip_ws(chars, m + 2)
    } else {
        m
    };
    starts_with(chars, m, "开市") || starts_with(chars, m, "開市")
}

/// Whether `周末休市` follows `i` before the end of the sentence (`。` or a line break) and
/// before `limit`.
fn weekend_follows(chars: &[char], i: usize, limit: Option<usize>) -> bool {
    let end = limit.unwrap_or(chars.len()).min(chars.len());
    let mut m = i;
    while m < end && chars[m] != '。' && chars[m] != '\n' {
        if starts_with(chars, m, WEEKEND_CLOSED) {
            return true;
        }
        m += 1;
    }
    false
}

/// The text before `pos` in its sentence (from the last line break, `。` or `；`), without the
/// leading enumeration (`（一）`, `一、`, `1.`) and the trailing colon or comma, at most
/// [`MAX_LABEL_CHARS`] characters (the last ones).
fn label_before(chars: &[char], pos: usize) -> String {
    let start = chars[..pos]
        .iter()
        .rposition(|c| matches!(c, '\n' | '。' | '；' | ';'))
        .map_or(0, |p| p + 1);
    let mut s: &[char] = &chars[start..pos];
    while let Some((first, rest)) = s.split_first() {
        if first.is_whitespace() {
            s = rest;
        } else {
            break;
        }
    }
    while let Some((last, rest)) = s.split_last() {
        if last.is_whitespace() || matches!(last, '：' | ':' | '，' | ',') {
            s = rest;
        } else {
            break;
        }
    }
    if matches!(s.first(), Some('（' | '(')) {
        if let Some(p) = s.iter().take(6).position(|c| matches!(c, '）' | ')')) {
            s = &s[p + 1..];
        }
    } else if let Some(p) = s.iter().take(4).position(|c| matches!(c, '、' | '.' | '．')) {
        if s[..p]
            .iter()
            .all(|c| c.is_ascii_digit() || "一二三四五六七八九十".contains(*c))
        {
            s = &s[p + 1..];
        }
    }
    let label: String = s.iter().collect();
    let label = label.trim();
    let skip = label.chars().count().saturating_sub(MAX_LABEL_CHARS);
    label.chars().skip(skip).collect()
}

/// The date of `token` in its explicit year, else in `year`.
fn anchored(token: &Token, year: i32) -> Result<NaiveDate, ParseError> {
    make_date(token.year.unwrap_or(year), token)
}

/// The date of `token` in its explicit year, else in the year that puts it within six months of
/// `anchor`.
fn relative(token: &Token, anchor: NaiveDate) -> Result<NaiveDate, ParseError> {
    let year = token.year.unwrap_or_else(|| {
        let gap = (token.month as i32) - (anchor.month() as i32);
        if gap > 6 {
            anchor.year() - 1
        } else if gap < -6 {
            anchor.year() + 1
        } else {
            anchor.year()
        }
    });
    make_date(year, token)
}

fn make_date(year: i32, token: &Token) -> Result<NaiveDate, ParseError> {
    NaiveDate::from_ymd_opt(year, token.month, token.day)
        .ok_or_else(|| ParseError::Invalid(format!("{}月{}日 is not a date of {year}", token.month, token.day)))
}

fn skip_ws(chars: &[char], mut i: usize) -> usize {
    while chars.get(i).is_some_and(|c| c.is_whitespace()) {
        i += 1;
    }
    i
}

fn starts_with(chars: &[char], i: usize, pat: &str) -> bool {
    (i..).zip(pat.chars()).all(|(j, p)| chars.get(j) == Some(&p))
}

/// `YYYY` at the start of `s`, not followed by another digit, and the rest of `s`.
fn leading_year(s: &str) -> Option<(i32, &str)> {
    if s.bytes().take_while(u8::is_ascii_digit).count() != 4 {
        return None;
    }
    Some((s[..4].parse().ok()?, &s[4..]))
}

/// The last `YYYY-MM-DD` of `text`.
fn last_iso_date(text: &str) -> Option<NaiveDate> {
    let b = text.as_bytes();
    let shape = |i: usize| {
        b[i..i + 10].iter().enumerate().all(|(k, c)| {
            if k == 4 || k == 7 {
                *c == b'-'
            } else {
                c.is_ascii_digit()
            }
        })
    };
    let isolated =
        |i: usize| (i == 0 || !b[i - 1].is_ascii_digit()) && b.get(i + 10).is_none_or(|c| !c.is_ascii_digit());
    (0..b.len().saturating_sub(9))
        .rev()
        .filter(|&i| shape(i) && isolated(i))
        .find_map(|i| NaiveDate::parse_from_str(&text[i..i + 10], "%Y-%m-%d").ok())
}

/// The date in a link of the form `…/c_YYYYMMDD_….shtml`.
fn href_date(href: &str) -> Option<NaiveDate> {
    href.match_indices("c_").find_map(|(i, _)| {
        let digits = href.get(i + 2..i + 10)?;
        if href.as_bytes().get(i + 10) != Some(&b'_') || !digits.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        NaiveDate::parse_from_str(digits, "%Y%m%d").ok()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::market::{HolidayCalendar, Market, TradingCalendar};

    const LIST: &str = include_str!("fixtures/sse_list_20261106.html");
    const NOTICE_2026: &str = include_str!("fixtures/sse_notice_2026.html");
    const NOTICE_2025: &str = include_str!("fixtures/sse_notice_2025.html");
    const NOTICE_2027: &str = include_str!("fixtures/sse_notice_2027_fictional.txt");

    /// The seven paragraphs of the 2026 annual-arrangement page, word for word.
    const SEVEN_2026: &str = "\
1月1日（星期四）至1月3日（星期六）休市，1月5日（星期一）起照常开市。
2月15日（星期日）至2月23日（星期一）休市，2月24日（星期二）起照常开市。
4月4日（星期六）至4月6日（星期一）休市，4月7日（星期二）起照常开市。
5月1日（星期五）至5月5日（星期二）休市，5月6日（星期三）起照常开市。
6月19日（星期五）至6月21日（星期日）休市，6月22日（星期一）起照常开市。
9月25日（星期五）至9月27日（星期日）休市，9月28日（星期一）起照常开市。
10月1日（星期四）至10月7日（星期三）休市，10月8日（星期四）起照常开市。";

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    fn holiday_file_2026() -> BTreeSet<NaiveDate> {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../configs/dev/quote/cna_holidays.txt");
        let text = std::fs::read_to_string(path).unwrap();
        let mut cal = HolidayCalendar::new();
        cal.parse_into(Market::CnA, &text).unwrap();
        d(2026, 1, 1)
            .iter_days()
            .take_while(|x| x.year() == 2026)
            .filter(|x| !cal.is_trading_day(Market::CnA, *x))
            .collect()
    }

    #[test]
    fn notice_2026_matches_the_holiday_file() {
        let n = parse_notice(2026, NOTICE_2026).unwrap();
        assert_eq!(n.weekdays.len(), 19);
        assert_eq!(n.weekdays, holiday_file_2026());
        assert!(n.weekday_mismatches.is_empty(), "{:?}", n.weekday_mismatches);
        assert!(n.duplicates.is_empty());
        let labels: Vec<&str> = n.sections.iter().map(|s| s.label.as_str()).collect();
        assert_eq!(
            labels,
            ["元旦", "春节", "清明节", "劳动节", "端午节", "中秋节", "国庆节"]
        );
        let reopen: Vec<NaiveDate> = n.sections.iter().map(|s| s.reopen.unwrap()).collect();
        assert_eq!(
            reopen,
            [
                d(2026, 1, 5),
                d(2026, 2, 24),
                d(2026, 4, 7),
                d(2026, 5, 6),
                d(2026, 6, 22),
                d(2026, 9, 28),
                d(2026, 10, 8)
            ]
        );
        // Stated weekend closures, including 20 September in the National Day paragraph.
        for w in [
            d(2026, 1, 4),
            d(2026, 2, 14),
            d(2026, 2, 28),
            d(2026, 5, 9),
            d(2026, 9, 20),
            d(2026, 10, 10),
        ] {
            assert!(n.weekend_closures.contains(&w), "{w} missing");
        }
        assert_eq!(n.sections[1].weekend, vec![d(2026, 2, 14), d(2026, 2, 28)]);
        assert_eq!(n.sections[6].weekend, vec![d(2026, 9, 20), d(2026, 10, 10)]);
        // Weekend days inside the closures.
        assert!(n.weekend_closures.contains(&d(2026, 1, 3)));
        assert!(n.weekend_closures.contains(&d(2026, 2, 15)));
        assert_eq!(n.weekend_closures.len(), 20);
    }

    #[test]
    fn seven_paragraphs_give_the_same_19_days() {
        let n = parse_notice(2026, SEVEN_2026).unwrap();
        assert_eq!(n.weekdays, holiday_file_2026());
        assert_eq!(n.sections.len(), 7);
        assert!(n.sections.iter().all(|s| s.label.is_empty()));
    }

    #[test]
    fn notice_2025_parses() {
        let n = parse_notice(2025, NOTICE_2025).unwrap();
        assert_eq!(n.sections.len(), 6);
        assert_eq!(n.sections[0].days, vec![d(2025, 1, 1)]);
        assert_eq!(n.sections[0].reopen, Some(d(2025, 1, 2)));
        assert_eq!(n.sections[5].label, "国庆节、中秋节");
        assert_eq!(n.weekdays.len(), 18);
        assert!(n.weekdays.contains(&d(2025, 2, 4)));
        assert!(n.weekdays.contains(&d(2025, 10, 8)));
        assert!(n.weekend_closures.contains(&d(2025, 1, 26)));
        assert!(n.weekend_closures.contains(&d(2025, 4, 27)));
        assert!(n.weekday_mismatches.is_empty());
    }

    #[test]
    fn fictional_2027_notice_gives_17_days() {
        let n = parse_notice(2027, NOTICE_2027).unwrap();
        let expected: BTreeSet<NaiveDate> = [
            d(2027, 1, 1),
            d(2027, 2, 8),
            d(2027, 2, 9),
            d(2027, 2, 10),
            d(2027, 2, 11),
            d(2027, 2, 12),
            d(2027, 4, 5),
            d(2027, 5, 3),
            d(2027, 5, 4),
            d(2027, 5, 5),
            d(2027, 6, 14),
            d(2027, 9, 15),
            d(2027, 10, 1),
            d(2027, 10, 4),
            d(2027, 10, 5),
            d(2027, 10, 6),
            d(2027, 10, 7),
        ]
        .into_iter()
        .collect();
        assert_eq!(n.weekdays, expected);
        assert_eq!(n.sections.len(), 7);
        assert!(n.weekday_mismatches.is_empty());
    }

    #[test]
    fn range_across_the_new_year_starts_in_the_year_before() {
        let n = parse_notice(
            2023,
            "元旦：12月31日（星期六）至1月2日（星期一）休市，1月3日（星期二）起照常开市。",
        )
        .unwrap();
        assert_eq!(n.weekdays, BTreeSet::from([d(2023, 1, 2)]));
        assert_eq!(n.weekend_closures, BTreeSet::from([d(2022, 12, 31), d(2023, 1, 1)]));
        assert_eq!(n.sections[0].reopen, Some(d(2023, 1, 3)));
        assert!(n.weekday_mismatches.is_empty());
        let n = parse_notice(2026, "12月31日（星期三）至1月2日（星期五）休市，1月5日（星期一）起照常开市。另外，12月27日（星期六）为周末休市。").unwrap();
        assert_eq!(
            n.weekdays,
            BTreeSet::from([d(2025, 12, 31), d(2026, 1, 1), d(2026, 1, 2)])
        );
        assert!(n.weekend_closures.contains(&d(2025, 12, 27)));
        assert!(n.weekday_mismatches.is_empty());
    }

    #[test]
    fn explicit_years_and_full_width_digits() {
        let n = parse_notice(
            2026,
            "２０２５年１２月３１日（星期三）至２０２６年１月２日（星期五）休市，1 月 5 日（ 星期一 ）起照常开市。",
        )
        .unwrap();
        assert_eq!(
            n.weekdays,
            BTreeSet::from([d(2025, 12, 31), d(2026, 1, 1), d(2026, 1, 2)])
        );
        assert_eq!(n.sections[0].reopen, Some(d(2026, 1, 5)));
        assert!(n.weekday_mismatches.is_empty());
    }

    #[test]
    fn listed_single_days_and_html_entities() {
        let n = parse_notice(
            2026,
            "<p>（一）元旦：1月1日（星期四）、1月2日（星期五）休市，&nbsp;1月5日（星期一）起照常开市。</p>",
        )
        .unwrap();
        assert_eq!(n.sections.len(), 1);
        assert_eq!(n.sections[0].days, vec![d(2026, 1, 1), d(2026, 1, 2)]);
        assert_eq!(n.sections[0].label, "元旦");
        assert_eq!(n.sections[0].reopen, Some(d(2026, 1, 5)));
    }

    #[test]
    fn single_holiday_notice_uses_the_same_parser() {
        let text = "根据中国证监会有关通知要求，现将2026年中秋节、国庆节休市安排公告如下：\
                    9月25日（星期五）至9月27日（星期日）休市，9月28日（星期一）起照常开市；\
                    10月1日（星期四）至10月7日（星期三）休市，10月8日（星期四）起照常开市。";
        let n = parse_notice(2026, text).unwrap();
        assert_eq!(n.sections.len(), 2);
        assert_eq!(n.weekdays.len(), 6);
        assert_eq!(n.sections[1].reopen, Some(d(2026, 10, 8)));
        assert!(n.sections[0].label.chars().count() <= MAX_LABEL_CHARS);
    }

    #[test]
    fn weekday_mismatches_and_missing_weekdays_are_recorded() {
        let n = parse_notice(
            2026,
            "1月1日（星期五）至1月3日休市，1月5日（星期一）起照常开市。另外，1月4日（星期一）为周末休市。",
        )
        .unwrap();
        assert_eq!(
            n.weekday_mismatches,
            vec![
                WeekdayMismatch {
                    date: d(2026, 1, 3),
                    stated: None,
                    actual: Weekday::Sat
                },
                WeekdayMismatch {
                    date: d(2026, 1, 1),
                    stated: Some(Weekday::Fri),
                    actual: Weekday::Thu
                },
                WeekdayMismatch {
                    date: d(2026, 1, 4),
                    stated: Some(Weekday::Mon),
                    actual: Weekday::Sun
                },
            ]
        );
    }

    #[test]
    fn duplicates_are_recorded() {
        let n = parse_notice(
            2026,
            "1月1日（星期四）至1月2日（星期五）休市。1月2日（星期五）休市，1月5日（星期一）起照常开市。",
        )
        .unwrap();
        assert_eq!(n.duplicates, vec![d(2026, 1, 2)]);
        assert_eq!(n.sections.len(), 2);
        assert_eq!(n.sections[0].reopen, None);
    }

    #[test]
    fn text_without_closures_is_a_layout_change() {
        assert!(matches!(
            parse_notice(2026, "上海证券交易所 2025年12月22日"),
            Err(ParseError::LayoutChanged(_))
        ));
        assert!(matches!(parse_notice(2026, LIST), Err(ParseError::LayoutChanged(_))));
        assert!(matches!(parse_notice(2026, ""), Err(ParseError::LayoutChanged(_))));
    }

    #[test]
    fn impossible_dates_and_ranges_are_invalid() {
        assert!(matches!(
            parse_notice(2026, "2月30日（星期一）休市"),
            Err(ParseError::Invalid(_))
        ));
        assert!(matches!(
            parse_notice(2026, "2月10日（星期二）至2月3日（星期二）休市"),
            Err(ParseError::Invalid(_))
        ));
        assert!(matches!(
            parse_notice(2026, "1月1日（星期四）至3月1日（星期日）休市"),
            Err(ParseError::Invalid(_))
        ));
    }

    #[test]
    fn list_fixture_has_the_annual_and_holiday_notices() {
        let entries = parse_list(LIST).unwrap();
        assert_eq!(entries.len(), 15);
        let annual: Vec<(i32, &str, Option<NaiveDate>)> = entries
            .iter()
            .filter_map(|e| match e.kind {
                ListKind::AnnualNotice { year } => Some((year, e.href.as_str(), e.date)),
                _ => None,
            })
            .collect();
        assert_eq!(
            annual,
            vec![
                (
                    2026,
                    "/disclosure/announcement/general/c/c_20251222_10802507.shtml",
                    Some(d(2025, 12, 22))
                ),
                (
                    2025,
                    "/disclosure/announcement/general/c/c_20241223_10767108.shtml",
                    Some(d(2024, 12, 23))
                ),
            ]
        );
        let holidays_2026: Vec<&str> = entries
            .iter()
            .filter_map(|e| match &e.kind {
                ListKind::HolidayNotice { year: 2026, name } => Some(name.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(holidays_2026, ["中秋节、国庆节", "端午节", "劳动节", "清明节", "春节"]);
        // The listed date wins over the date in the link.
        assert_eq!(entries[0].date, Some(d(2026, 9, 17)));
        assert!(entries[0].href.contains("c_20260915_"));
        assert!(entries.iter().all(|e| e.kind != ListKind::Other));
    }

    #[test]
    fn list_ignores_other_titles_and_reads_dates_from_links() {
        let html = r#"<a href="/home/">首页</a><a href="/disclosure/dealinstruc/closed/">休市安排</a>
            <ul><li><a href="/c/c_20271222_1.shtml" title="关于上海证券交易所2028年部分节假日休市安排的通知">关于…</a></li>
            <li><a href="/c/c_20271222_1.shtml">关于上海证券交易所2028年部分节假日休市安排的通知</a></li></ul>"#;
        let entries = parse_list(html).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].kind, ListKind::Other);
        assert_eq!(entries[0].title, "休市安排");
        assert_eq!(entries[1].kind, ListKind::AnnualNotice { year: 2028 });
        assert_eq!(entries[1].title, "关于上海证券交易所2028年部分节假日休市安排的通知");
        assert_eq!(entries[1].date, Some(d(2027, 12, 22)));
    }

    #[test]
    fn list_without_notices_is_a_layout_change() {
        assert!(matches!(parse_list(""), Err(ParseError::LayoutChanged(_))));
        assert!(matches!(
            parse_list("<a href=\"/x\">休市安排</a><a href=\"/y\">首页</a>"),
            Err(ParseError::LayoutChanged(_))
        ));
        assert!(matches!(parse_list(NOTICE_2026), Err(ParseError::LayoutChanged(_))));
    }

    #[test]
    fn list_paging_call() {
        assert_eq!(
            parse_paging(LIST),
            Some(ListPaging {
                pages: 6,
                current: 1,
                name: "s_list".into(),
                ext: "shtml".into(),
                total: 84
            })
        );
        assert_eq!(parse_paging("<p>no paging</p>"), None);
    }

    #[test]
    fn titles_are_classified() {
        assert_eq!(
            classify_title("关于上海证券交易所2027年部分节假日休市安排的通知"),
            ListKind::AnnualNotice { year: 2027 }
        );
        assert_eq!(
            classify_title(" 关于上海证券交易所 ２０２７ 年部分节假日休市安排的通知 "),
            ListKind::AnnualNotice { year: 2027 }
        );
        assert_eq!(
            classify_title("关于2025年国庆节、中秋节休市安排的公告"),
            ListKind::HolidayNotice {
                year: 2025,
                name: "国庆节、中秋节".into()
            }
        );
        assert_eq!(
            classify_title("关于上海证券交易所2027年部分节假日休市安排的通知（更正）"),
            ListKind::Other
        );
        assert_eq!(classify_title("关于2025年休市安排的公告"), ListKind::Other);
        assert_eq!(classify_title("关于20251年春节休市安排的公告"), ListKind::Other);
        assert_eq!(classify_title("休市安排"), ListKind::Other);
    }

    #[test]
    fn dates_near_links() {
        assert_eq!(last_iso_date("2026-01-02 x 2026-09-17\n"), Some(d(2026, 9, 17)));
        assert_eq!(last_iso_date("12026-09-17"), None);
        assert_eq!(last_iso_date("2026-13-01"), None);
        assert_eq!(href_date("/c/c_20251222_10802507.shtml"), Some(d(2025, 12, 22)));
        assert_eq!(href_date("/c/c_2025122_1.shtml"), None);
    }
}
