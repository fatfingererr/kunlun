//! Stand-in exchange sites for kunlun-quote's trading calendar: the SSE holiday list and its
//! notices, and the SZSE month calendar, answered over HTTP/1.1 on a loopback port. The test
//! decides what is published and when ([`FakeExchange::publish_annual`],
//! [`FakeExchange::publish_szse`]) and reads every request back ([`FakeExchange::requests`]);
//! nothing reaches beyond the loopback interface.
//!
//! | Path | Answer |
//! |---|---|
//! | [`LIST_PATH`] | The holiday list page in the SSE layout (`<dd><span>YYYY-MM-DD</span><a href="…" title="…">…</a></dd>`, newest first, without paging), one entry per published notice |
//! | `/sse/notice/{name}.shtml` | A published notice as given (`text/html`) |
//! | `/szse/monthList?month=YYYY-MM` | The month in the SZSE format: one `{"zrxh","jybz","jyrq"}` record per day, `jybz = "0"` on weekends and on the closed weekdays of a published year; `"data": []` for a year not published |
//! | Anything else | 404 |
//!
//! kunlun-quote's `[calendar]` points at it with [`sse_list_url`], [`sse_base_url`] and
//! [`szse_month_url`]; the notices list their pages site-relative, as the SSE list does.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard};

use anyhow::{anyhow, Context, Result};
use chrono::{Datelike, NaiveDate};
use kunlun_common::market::trading_calendar::is_weekday;
use kunlun_common::market::trading_calendar::sse::parse_notice;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

/// Path of the SSE holiday list page.
pub const LIST_PATH: &str = "/sse/list/";
/// Directory of the SSE notices: `{NOTICE_DIR}{name}.shtml`.
pub const NOTICE_DIR: &str = "/sse/notice/";
/// Path of the SZSE month calendar; the month is the query `month=YYYY-MM`.
pub const SZSE_PATH: &str = "/szse/monthList";

/// The SSE annual notice of 2026 (the real page reduced to its article, a fixture of kunlun-common):
/// 19 weekday holidays.
pub const NOTICE_2026: &str = include_str!("../../../common/src/market/trading_calendar/fixtures/sse_notice_2026.html");
/// A fictional SSE annual notice of 2027 (a fixture of kunlun-common, not published by the SSE):
/// 17 weekday holidays, 1 January among them.
pub const NOTICE_2027_FICTIONAL: &str =
    include_str!("../../../common/src/market/trading_calendar/fixtures/sse_notice_2027_fictional.txt");

/// `nowdate` of the SZSE answers (not read by kunlun-quote).
const NOWDATE: &str = "2026-11-09";
/// Longest request head read (bytes).
const MAX_HEAD_BYTES: usize = 16 * 1024;
const HTML: &str = "text/html";
const JSON: &str = "application/json;charset=UTF-8";

/// `[calendar] sse_list_url` of a kunlun-quote reading the stand-in sites on `port`.
pub fn sse_list_url(port: u16) -> String {
    format!("http://127.0.0.1:{port}{LIST_PATH}")
}

/// `[calendar] sse_base_url` of a kunlun-quote reading the stand-in sites on `port`.
pub fn sse_base_url(port: u16) -> String {
    format!("http://127.0.0.1:{port}")
}

/// `[calendar] szse_month_url` of a kunlun-quote reading the stand-in sites on `port`.
pub fn szse_month_url(port: u16) -> String {
    format!("http://127.0.0.1:{port}{SZSE_PATH}?month={{month}}")
}

/// Title of the SSE annual notice of `year`.
pub fn annual_title(year: i32) -> String {
    format!("关于上海证券交易所{year}年部分节假日休市安排的通知")
}

/// The weekday holidays a notice of `year` states, read the way kunlun-quote reads it.
pub fn notice_weekdays(year: i32, text: &str) -> Result<BTreeSet<NaiveDate>> {
    parse_notice(year, text)
        .map(|n| n.weekdays)
        .map_err(|e| anyhow!("the {year} notice: {e}"))
}

/// A notice on the list.
#[derive(Debug, Clone)]
struct Notice {
    /// Date shown on the list
    listed: NaiveDate,
    title: String,
    body: String,
}

/// What the sites publish, and what they were asked.
#[derive(Debug, Default)]
struct Site {
    /// Published notices by file name
    notices: BTreeMap<String, Notice>,
    /// Published SZSE years and their closed weekdays
    szse: BTreeMap<i32, BTreeSet<NaiveDate>>,
    /// Every request: its target and the status answered
    requests: Vec<(String, u16)>,
}

impl Site {
    /// Status, content type and body for a GET of `target`.
    fn answer(&self, target: &str) -> (u16, &'static str, String) {
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        if path == LIST_PATH {
            return (200, HTML, self.list_page());
        }
        if path == SZSE_PATH {
            let month = query
                .split('&')
                .find_map(|kv| kv.strip_prefix("month="))
                .and_then(|m| NaiveDate::parse_from_str(&format!("{m}-01"), "%Y-%m-%d").ok());
            return match month {
                Some(first) => (200, JSON, self.month_json(first)),
                None => (400, HTML, format!("bad month in {target}")),
            };
        }
        let notice = path
            .strip_prefix(NOTICE_DIR)
            .and_then(|rest| rest.strip_suffix(".shtml"))
            .and_then(|name| self.notices.get(name));
        match notice {
            Some(n) => (200, HTML, n.body.clone()),
            None => (404, HTML, format!("{path} not found")),
        }
    }

    /// The list page: published notices, newest first.
    fn list_page(&self) -> String {
        let mut listed: Vec<(&String, &Notice)> = self.notices.iter().collect();
        listed.sort_by(|a, b| b.1.listed.cmp(&a.1.listed).then_with(|| b.0.cmp(a.0)));
        let entries: String = listed
            .into_iter()
            .map(|(name, n)| format!("<dd><span>{}</span><a href=\"{NOTICE_DIR}{name}.shtml\" title=\"{t}\" target=\"_blank\">{t}</a></dd>\n", n.listed, t = n.title))
            .collect();
        format!(
            "<!DOCTYPE html>\n<html>\n<head>\n<meta charset=\"utf-8\">\n<title>休市安排 | 上海证券交易所</title>\n</head>\n<body>\n\
             <div class=\"sse_list_1 js_listPage\" id=\"sse_list_1\">\n<dl>\n{entries}</dl>\n</div>\n</body>\n</html>\n"
        )
    }

    /// The SZSE answer for the month starting on `first`.
    fn month_json(&self, first: NaiveDate) -> String {
        let Some(closed) = self.szse.get(&first.year()) else {
            return format!(r#"{{"data":[],"nowdate":"{NOWDATE}"}}"#);
        };
        let days: Vec<String> = first
            .iter_days()
            .take_while(|d| d.month() == first.month())
            .map(|d| {
                let trading = is_weekday(d) && !closed.contains(&d);
                format!(
                    r#"{{"zrxh":{},"jybz":"{}","jyrq":"{d}"}}"#,
                    d.weekday().num_days_from_sunday() + 1,
                    u8::from(trading)
                )
            })
            .collect();
        format!(r#"{{"data":[{}],"nowdate":"{NOWDATE}"}}"#, days.join(","))
    }
}

/// The stand-in exchange sites on a loopback port; dropped, they stop listening.
pub struct FakeExchange {
    port: u16,
    site: Arc<Mutex<Site>>,
    task: JoinHandle<()>,
}

impl Drop for FakeExchange {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl FakeExchange {
    /// Listen on a free loopback port with nothing published: the list page has no entry and
    /// every SZSE month is unpublished.
    pub async fn start() -> Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .context("bind the fake exchange")?;
        let port = listener.local_addr()?.port();
        let site = Arc::new(Mutex::new(Site::default()));
        let shared = site.clone();
        let task = tokio::spawn(async move {
            loop {
                let Ok((sock, _)) = listener.accept().await else {
                    return;
                };
                tokio::spawn(serve(shared.clone(), sock));
            }
        });
        Ok(Self { port, site, task })
    }

    /// The port it listens on.
    pub fn port(&self) -> u16 {
        self.port
    }

    fn site(&self) -> MutexGuard<'_, Site> {
        self.site.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Publish the annual notice of `year` at `{NOTICE_DIR}{name}.shtml` with `body` (HTML or
    /// text), listed on `listed` under [`annual_title`]; a notice of the same name is replaced.
    pub fn publish_annual(&self, year: i32, name: &str, listed: NaiveDate, body: &str) {
        self.publish_notice(name, listed, &annual_title(year), body);
    }

    /// Publish a notice at `{NOTICE_DIR}{name}.shtml`, listed on `listed` under `title`.
    pub fn publish_notice(&self, name: &str, listed: NaiveDate, title: &str, body: &str) {
        self.site().notices.insert(
            name.to_string(),
            Notice {
                listed,
                title: title.to_string(),
                body: body.to_string(),
            },
        );
    }

    /// Publish SZSE's twelve months of `year`: weekends and `closed` without trading.
    pub fn publish_szse(&self, year: i32, closed: BTreeSet<NaiveDate>) {
        self.site().szse.insert(year, closed);
    }

    /// Every request so far, in arrival order: its target (path and query) and the status
    /// answered.
    pub fn requests(&self) -> Vec<(String, u16)> {
        self.site().requests.clone()
    }
}

/// Answer one connection: a single GET, then close.
async fn serve(site: Arc<Mutex<Site>>, mut sock: TcpStream) {
    let mut head = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        if head.len() > MAX_HEAD_BYTES {
            return;
        }
        match sock.read(&mut chunk).await {
            Ok(0) | Err(_) => {
                return;
            }
            Ok(n) => head.extend_from_slice(&chunk[..n]),
        }
    }
    let text = String::from_utf8_lossy(&head);
    let mut line = text.split_whitespace();
    let method = line.next().unwrap_or_default().to_string();
    let target = line.next().unwrap_or("/").to_string();
    let (status, content_type, body) = {
        let mut site = site.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let answer = if method == "GET" {
            site.answer(&target)
        } else {
            (405, HTML, format!("{method} not allowed"))
        };
        site.requests.push((target, answer.0));
        answer
    };
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        _ => "Method Not Allowed",
    };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = sock.write_all(head.as_bytes()).await;
    let _ = sock.write_all(body.as_bytes()).await;
    let _ = sock.shutdown().await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use kunlun_common::market::trading_calendar::sse::{parse_list, ListKind};
    use kunlun_common::market::trading_calendar::szse::{parse_month, SzseMonth};

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).expect("date")
    }

    #[test]
    fn the_pages_read_as_the_exchange_sites_do() {
        let mut site = Site::default();
        site.notices.insert(
            "c_20251222_10802507".into(),
            Notice {
                listed: d(2025, 12, 22),
                title: annual_title(2026),
                body: NOTICE_2026.into(),
            },
        );
        site.notices.insert(
            "c_20261222_10900001".into(),
            Notice {
                listed: d(2026, 12, 22),
                title: annual_title(2027),
                body: NOTICE_2027_FICTIONAL.into(),
            },
        );
        let entries = parse_list(&site.list_page()).expect("list");
        let read: Vec<(String, Option<NaiveDate>, ListKind)> =
            entries.into_iter().map(|e| (e.href, e.date, e.kind)).collect();
        assert_eq!(
            read,
            [
                (
                    "/sse/notice/c_20261222_10900001.shtml".to_string(),
                    Some(d(2026, 12, 22)),
                    ListKind::AnnualNotice { year: 2027 }
                ),
                (
                    "/sse/notice/c_20251222_10802507.shtml".to_string(),
                    Some(d(2025, 12, 22)),
                    ListKind::AnnualNotice { year: 2026 }
                ),
            ]
        );
        assert_eq!(notice_weekdays(2026, NOTICE_2026).expect("2026").len(), 19);
        let y2027 = notice_weekdays(2027, NOTICE_2027_FICTIONAL).expect("2027");
        assert!(y2027.len() == 17 && y2027.contains(&d(2027, 1, 1)));

        let (status, _, body) = site.answer("/szse/monthList?month=2027-01");
        assert_eq!(
            (status, parse_month(2027, 1, &body).expect("unpublished")),
            (200, SzseMonth::Unpublished)
        );
        site.szse.insert(2027, y2027);
        let (_, content_type, body) = site.answer("/szse/monthList?month=2027-01");
        let SzseMonth::Published(days) = parse_month(2027, 1, &body).expect("published") else {
            panic!("2027-01 is published: {body}");
        };
        let closed: Vec<NaiveDate> = days
            .iter()
            .filter(|(day, trading)| !trading && is_weekday(*day))
            .map(|(day, _)| *day)
            .collect();
        assert_eq!((content_type, days.len(), closed), (JSON, 31, vec![d(2027, 1, 1)]));
        assert_eq!(site.answer("/sse/notice/c_20261222_10900001.shtml").0, 200);
        assert_eq!(site.answer("/sse/notice/other.shtml").0, 404);
        assert_eq!(site.answer("/szse/monthList?month=x").0, 400);
    }
}
