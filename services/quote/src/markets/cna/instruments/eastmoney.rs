//! The answer format of Eastmoney's list endpoint ([`parse_page`]), which the `file` source of the
//! instrument master reads as well, and, with the cargo feature `cn-vendor-sources`,
//! `EastmoneyClist`: the endpoint as a source of the instrument master, one board per filter and
//! 100 rows a page.
//!
//! ```text
//! GET {clist_url}?pn=1&pz=100&po=0&np=1&fltt=2&invt=2&fid=f12&fs=m:1+t:2&fields=f1,f2,f12,f13,f14,f18,f26,f38,f39,f100,f292,f350,f351
//! Referer: <[markets.cna.instruments.eastmoney] referer>
//!
//! 200 {"rc":0,"data":{"total":1700,"diff":[{"f1":2,"f2":11.81,"f12":"000001","f13":0,"f14":"平安银行","f18":11.71,
//!      "f26":19910403,"f38":19405918198.0,"f39":19405684991.0,"f100":"银行Ⅱ","f292":3,"f350":12.88,"f351":10.54}]}}
//! ```
//!
//! | `fs` | Board |
//! |---|---|
//! | `m:1+t:2` | SSE main board |
//! | `m:1+t:23` | STAR |
//! | `m:0+t:6` | SZSE main board |
//! | `m:0+t:80` | ChiNext |
//! | `m:0+t:81+s:2048` | BSE |
//!
//! | Field | Meaning |
//! |---|---|
//! | `f12` / `f14` | code / short name (as the exchange writes it: full-width letters, double spaces) |
//! | `f2` | last price; `-` without a trade (suspended, delisted, or a list of the new day before the open) |
//! | `f18` | previous close of the source's day (the reference price on an ex-date) |
//! | `f350` / `f351` | upper / lower limit; `-` without a limit |
//! | `f26` | listing date `YYYYMMDD`; `-` before the listing |
//! | `f38` / `f39` | total / free-float shares |
//! | `f100` | industry |
//! | `f292` | trading status: 3 trading, 7 delisted or merged, 9 issued but not listed yet |
//!
//! With `fltt=2` numbers come as JSON numbers without trailing zeros (`5.0`, `3.2`) and a missing
//! value as the string `"-"`; prices are read as their decimal text, never through arithmetic on
//! floating point. A page past the end has no rows (or `"data": null`). An answer with an `rc`
//! other than 0, a status of `[markets.cna.instruments.breaker] block_statuses` (403, 429, 456),
//! another status, a body that is not this JSON, a timeout or a broken connection is a failed
//! page ([`super::source::PageOutcome::Anomaly`]).

#[cfg(feature = "cn-vendor-sources")]
use std::borrow::Cow;
#[cfg(feature = "cn-vendor-sources")]
use std::time::{Duration, Instant};

#[cfg(feature = "cn-vendor-sources")]
use async_trait::async_trait;
use kunlun_common::instrument::Board;
#[cfg(feature = "cn-vendor-sources")]
use reqwest::header::{HeaderMap, HeaderValue, REFERER};
use serde_json::Value;

use super::source::RawInstrument;
#[cfg(feature = "cn-vendor-sources")]
use super::source::{PageOutcome, PageSource, Paging, PAGE_ROWS};
use crate::markets::cna::source::sina::snippet;
#[cfg(feature = "cn-vendor-sources")]
use crate::markets::cna::source::sina::transport;
#[cfg(feature = "cn-vendor-sources")]
use crate::markets::cna::source::{AnomalyKind, FetchOutcome};

/// Fields asked for.
pub const CLIST_FIELDS: &str = "f1,f2,f12,f13,f14,f18,f26,f38,f39,f100,f292,f350,f351";

/// The list filter (`fs`) of a board.
pub const fn board_filter(board: Board) -> &'static str {
    match board {
        Board::SseMain => "m:1+t:2",
        Board::Star => "m:1+t:23",
        Board::SzseMain => "m:0+t:6",
        Board::Chinext => "m:0+t:80",
        Board::Bse => "m:0+t:81+s:2048",
    }
}

/// Request URL of page `page` of `board`.
#[cfg(feature = "cn-vendor-sources")]
pub fn clist_url(base_url: &str, board: Board, page: u32) -> String {
    format!(
        "{base_url}?pn={page}&pz={PAGE_ROWS}&po=0&np=1&fltt=2&invt=2&fid=f12&fs={}&fields={CLIST_FIELDS}",
        board_filter(board)
    )
}

/// The decimal text of a JSON value: a number as written, a numeric string as it is; `None` for
/// `"-"`, an empty string, `null` or anything else.
pub fn decimal(v: Option<&Value>) -> Option<String> {
    match v? {
        Value::Number(n) => Some(n.to_string()),
        Value::String(s) => {
            let t = s.trim();
            (!t.is_empty()
                && t != "-"
                && t.bytes().all(|b| b.is_ascii_digit() || b == b'.' || b == b'-')
                && t.bytes().any(|b| b.is_ascii_digit()))
            .then(|| t.to_string())
        }
        _ => None,
    }
}

/// A whole number of a JSON value (`19405918198.0` included); `None` for `"-"` and anything
/// that is not a whole number.
pub fn whole(v: Option<&Value>) -> Option<i64> {
    let text = decimal(v)?;
    let (int, frac) = text.split_once('.').unwrap_or((&text, ""));
    if !frac.bytes().all(|b| b == b'0') {
        return None;
    }
    int.parse().ok()
}

/// A text of a JSON value; `None` for `"-"`, an empty string or a non-string.
pub fn text(v: Option<&Value>) -> Option<String> {
    match v? {
        Value::String(s) if !s.trim().is_empty() && s.trim() != "-" => Some(s.clone()),
        _ => None,
    }
}

/// One entry of `diff` as a raw row; `None` without a code.
pub fn parse_entry(e: &Value) -> Option<RawInstrument> {
    let symbol = text(e.get("f12"))?;
    Some(RawInstrument {
        symbol,
        board: None,
        name: text(e.get("f14")).unwrap_or_default(),
        last: decimal(e.get("f2")),
        prev_close: decimal(e.get("f18")),
        limit_up: decimal(e.get("f350")),
        limit_down: decimal(e.get("f351")),
        list_date: whole(e.get("f26"))
            .and_then(|v| u32::try_from(v).ok())
            .filter(|v| *v > 0),
        total_shares: whole(e.get("f38")),
        float_shares: whole(e.get("f39")),
        industry: text(e.get("f100")),
        trade_status: whole(e.get("f292")),
    })
}

/// The rows and `total` of a list answer body; an error for a body that is not the list JSON.
pub fn parse_page(body: &str) -> Result<(Vec<RawInstrument>, Option<u32>), String> {
    let v: Value = serde_json::from_str(body.trim()).map_err(|e| format!("{e}: {}", snippet(body)))?;
    let rc = v.get("rc").and_then(Value::as_i64).unwrap_or(-1);
    if rc != 0 {
        return Err(format!("rc={rc}: {}", snippet(body)));
    }
    let Some(data) = v.get("data").filter(|d| !d.is_null()) else {
        return Ok((Vec::new(), None));
    };
    let total = data
        .get("total")
        .and_then(Value::as_u64)
        .and_then(|t| u32::try_from(t).ok());
    let entries: Vec<&Value> = match data.get("diff") {
        Some(Value::Array(a)) => a.iter().collect(),
        Some(Value::Object(o)) => o.values().collect(),
        None | Some(Value::Null) => Vec::new(),
        Some(other) => {
            return Err(format!("diff is not a list: {}", snippet(&other.to_string())));
        }
    };
    Ok((entries.into_iter().filter_map(parse_entry).collect(), total))
}

/// Classify one answer (see the module documentation).
#[cfg(feature = "cn-vendor-sources")]
pub fn classify(http_status: u16, body: &[u8], block_statuses: &[u16], elapsed_ms: u32) -> PageOutcome {
    let text: Cow<'_, str> = String::from_utf8_lossy(body);
    if block_statuses.contains(&http_status) {
        return PageOutcome::Anomaly {
            kind: AnomalyKind::Blocked(http_status),
            http_status,
            detail: snippet(&text),
        };
    }
    if http_status != 200 {
        return PageOutcome::Anomaly {
            kind: AnomalyKind::Status(http_status),
            http_status,
            detail: snippet(&text),
        };
    }
    match parse_page(&text) {
        Ok((rows, total)) => PageOutcome::Rows {
            rows,
            total,
            http_status,
            elapsed_ms,
        },
        Err(detail) => PageOutcome::Anomaly {
            kind: AnomalyKind::Body,
            http_status,
            detail,
        },
    }
}

/// The outcome of a failed transport, as a page anomaly.
#[cfg(feature = "cn-vendor-sources")]
pub fn transport_anomaly(e: &reqwest::Error, http_status: u16) -> PageOutcome {
    match transport(e, http_status) {
        FetchOutcome::Anomaly {
            kind,
            http_status,
            detail,
        } => PageOutcome::Anomaly {
            kind,
            http_status,
            detail,
        },
        _ => PageOutcome::Anomaly {
            kind: AnomalyKind::Connect,
            http_status,
            detail: e.to_string(),
        },
    }
}

/// An HTTP client with `user_agent`, `referer` (none when empty) and `timeout_ms`.
#[cfg(feature = "cn-vendor-sources")]
pub fn http_client(user_agent: &str, referer: &str, timeout_ms: u64, section: &str) -> Result<reqwest::Client, String> {
    let mut headers = HeaderMap::new();
    if !referer.is_empty() {
        let v = HeaderValue::from_str(referer).map_err(|e| format!("{section} referer: {e}"))?;
        headers.insert(REFERER, v);
    }
    let timeout = Duration::from_millis(timeout_ms.max(1));
    reqwest::Client::builder()
        .user_agent(user_agent.to_string())
        .default_headers(headers)
        .timeout(timeout)
        .connect_timeout(timeout)
        .gzip(true)
        .build()
        .map_err(|e| format!("cannot build the HTTP client: {e}"))
}

/// GET `url` with `client`; the status, the body and the duration, or the failed transport.
#[cfg(feature = "cn-vendor-sources")]
pub async fn get(client: &reqwest::Client, url: &str) -> Result<(u16, Vec<u8>, u32), PageOutcome> {
    let started = Instant::now();
    let resp = client.get(url).send().await.map_err(|e| transport_anomaly(&e, 0))?;
    let status = resp.status().as_u16();
    let body = resp.bytes().await.map_err(|e| transport_anomaly(&e, status))?;
    Ok((
        status,
        body.to_vec(),
        u32::try_from(started.elapsed().as_millis()).unwrap_or(u32::MAX),
    ))
}

/// Eastmoney's list endpoint over HTTP(S).
#[cfg(feature = "cn-vendor-sources")]
pub struct EastmoneyClist {
    client: reqwest::Client,
    base_url: String,
    block_statuses: Vec<u16>,
}

#[cfg(feature = "cn-vendor-sources")]
impl EastmoneyClist {
    /// A source of `base_url` with the headers and timeout given; makes no request.
    pub fn new(
        base_url: &str,
        user_agent: &str,
        referer: &str,
        timeout_ms: u64,
        block_statuses: &[u16],
    ) -> Result<Self, String> {
        let client = http_client(user_agent, referer, timeout_ms, "[markets.cna.instruments.eastmoney]")?;
        Ok(Self {
            client,
            base_url: base_url.to_string(),
            block_statuses: block_statuses.to_vec(),
        })
    }
}

#[cfg(feature = "cn-vendor-sources")]
#[async_trait]
impl PageSource for EastmoneyClist {
    fn name(&self) -> &'static str {
        "eastmoney"
    }

    fn paging(&self) -> Paging {
        Paging::PerBoard
    }

    async fn page(&self, board: Option<Board>, page: u32) -> PageOutcome {
        let board = board.unwrap_or(Board::SseMain);
        match get(&self.client, &clist_url(&self.base_url, board, page)).await {
            Ok((status, body, elapsed_ms)) => classify(status, &body, &self.block_statuses, elapsed_ms),
            Err(o) => o,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A page shaped like the endpoint's: trading, risk-warning and new shares, a delisted share
    /// and one not listed yet, numbers without trailing zeros, `-` for missing values.
    const PAGE: &str = r#"{"rc":0,"rt":6,"svr":177622160,"lt":2,"full":1,"dlmkts":"8,10,128","dsc":"0","data":{"total":7,"diff":[
        {"f1":2,"f2":11.81,"f12":"000001","f13":0,"f14":"平安银行","f18":11.71,"f26":19910403,"f38":19405918198.0,"f39":19405684991.0,"f100":"银行Ⅱ","f292":3,"f350":12.88,"f351":10.54},
        {"f1":2,"f2":3.2,"f12":"000002","f13":0,"f14":"万  科Ａ","f18":3.2,"f26":19910129,"f38":11930709471.0,"f39":9715113154.0,"f100":"房地产开发","f292":3,"f350":3.52,"f351":2.88},
        {"f1":2,"f2":"-","f12":"000003","f13":0,"f14":"PT金田A","f18":2.71,"f26":19910703,"f38":"-","f39":"-","f100":"-","f292":7,"f350":"-","f351":"-"},
        {"f1":2,"f2":1.1,"f12":"000010","f13":0,"f14":"*ST美丽","f18":1.12,"f26":19951027,"f38":1149652292.0,"f39":951443100.0,"f100":"基础建设","f292":3,"f350":1.23,"f351":1.01},
        {"f1":2,"f2":7.12,"f12":"920306","f13":0,"f14":"天元重工","f18":7.14,"f26":20261029,"f38":120000000.0,"f39":30000000.0,"f100":"通用设备","f292":3,"f350":9.28,"f351":5.0},
        {"f1":2,"f2":114.89,"f12":"688827","f13":1,"f14":"C钶锐","f18":108.1,"f26":20261110,"f38":80000000.0,"f39":19000000.0,"f100":"半导体","f292":3,"f350":"-","f351":"-"},
        {"f1":2,"f2":"-","f12":"920309","f13":0,"f14":"菊乐股份","f18":31.92,"f26":"-","f38":"-","f39":"-","f100":"-","f292":9,"f350":"-","f351":"-"}]}}"#;

    #[test]
    fn pages_parse_with_their_missing_values() {
        let (rows, total) = parse_page(PAGE).unwrap();
        assert_eq!((rows.len(), total), (7, Some(7)));
        let r = &rows[0];
        assert_eq!(
            (
                r.symbol.as_str(),
                r.name.as_str(),
                r.last.as_deref(),
                r.prev_close.as_deref()
            ),
            ("000001", "平安银行", Some("11.81"), Some("11.71"))
        );
        assert_eq!(
            (
                r.limit_up.as_deref(),
                r.limit_down.as_deref(),
                r.list_date,
                r.trade_status
            ),
            (Some("12.88"), Some("10.54"), Some(19910403), Some(3))
        );
        assert_eq!(
            (r.total_shares, r.float_shares, r.industry.as_deref()),
            (Some(19_405_918_198), Some(19_405_684_991), Some("银行Ⅱ"))
        );
        assert_eq!(rows[1].name, "万  科Ａ", "the name as written");
        assert_eq!(
            (rows[1].last.as_deref(), rows[1].limit_up.as_deref()),
            (Some("3.2"), Some("3.52")),
            "no trailing zeros"
        );
        let delisted = &rows[2];
        assert_eq!(
            (
                delisted.last.as_deref(),
                delisted.limit_up.as_deref(),
                delisted.total_shares,
                delisted.industry.as_deref(),
                delisted.trade_status
            ),
            (None, None, None, None, Some(7))
        );
        assert_eq!(rows[4].limit_down.as_deref(), Some("5.0"));
        assert_eq!(
            (rows[5].limit_up.as_deref(), rows[5].list_date),
            (None, Some(20261110)),
            "a new listing without a limit"
        );
        assert_eq!(
            (rows[6].list_date, rows[6].trade_status, rows[6].prev_close.as_deref()),
            (None, Some(9), Some("31.92"))
        );
    }

    #[test]
    fn pages_past_the_end_and_broken_answers() {
        assert_eq!(
            parse_page(r#"{"rc":0,"data":{"total":1700,"diff":[]}}"#).unwrap(),
            (vec![], Some(1700))
        );
        assert_eq!(parse_page(r#"{"rc":0,"data":null}"#).unwrap(), (vec![], None));
        let (rows, _) = parse_page(
            r#"{"rc":0,"data":{"total":1,"diff":{"0":{"f12":"600519","f14":"贵州茅台","f2":1700,"f18":1690.5}}}}"#,
        )
        .unwrap();
        assert_eq!(
            (
                rows[0].symbol.as_str(),
                rows[0].last.as_deref(),
                rows[0].prev_close.as_deref()
            ),
            ("600519", Some("1700"), Some("1690.5"))
        );
        assert!(parse_page(r#"{"rc":102,"data":null}"#)
            .unwrap_err()
            .starts_with("rc=102"));
        assert!(parse_page("<html>502 Bad Gateway</html>").is_err());
        assert!(parse_page(r#"{"rc":0,"data":{"total":1,"diff":"x"}}"#).is_err());
    }

    #[cfg(feature = "cn-vendor-sources")]
    #[test]
    fn answers_are_classified() {
        assert!(matches!(
            classify(200, PAGE.as_bytes(), &[403], 5),
            PageOutcome::Rows {
                total: Some(7),
                elapsed_ms: 5,
                ..
            }
        ));
        assert!(matches!(
            classify(456, b"", &[403, 429, 456], 5),
            PageOutcome::Anomaly {
                kind: AnomalyKind::Blocked(456),
                ..
            }
        ));
        assert!(matches!(
            classify(502, b"<html>bad gateway</html>", &[403], 5),
            PageOutcome::Anomaly {
                kind: AnomalyKind::Status(502),
                ..
            }
        ));
        assert!(matches!(
            classify(200, b"{}", &[403], 5),
            PageOutcome::Anomaly {
                kind: AnomalyKind::Body,
                ..
            }
        ));
        assert_eq!(
            clist_url("https://example.invalid/clist", Board::Star, 3),
            "https://example.invalid/clist?pn=3&pz=100&po=0&np=1&fltt=2&invt=2&fid=f12&fs=m:1+t:23&fields=f1,f2,f12,f13,f14,f18,f26,f38,f39,f100,f292,f350,f351"
        );
    }

    #[test]
    fn values_and_filters() {
        let v = serde_json::json!({"a": 5.0, "b": "-", "c": "12.30", "d": 19405918198.0_f64, "e": 1.5, "f": null, "g": "", "h": "x1"});
        assert_eq!(
            (
                decimal(v.get("a")).as_deref(),
                decimal(v.get("b")),
                decimal(v.get("c")).as_deref()
            ),
            (Some("5.0"), None, Some("12.30"))
        );
        assert_eq!(
            (
                whole(v.get("d")),
                whole(v.get("e")),
                whole(v.get("f")),
                decimal(v.get("g")),
                decimal(v.get("h"))
            ),
            (Some(19_405_918_198), None, None, None, None)
        );
        assert_eq!(text(v.get("b")), None);
        let filters: Vec<&str> = Board::ALL.iter().map(|b| board_filter(*b)).collect();
        assert_eq!(
            filters,
            ["m:1+t:2", "m:1+t:23", "m:0+t:6", "m:0+t:80", "m:0+t:81+s:2048"]
        );
    }
}
