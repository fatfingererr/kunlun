//! [`SseMink`]: the Shanghai Stock Exchange's own 5-minute bars, one symbol per request, for the
//! symbols listed in Shanghai only (main board, STAR, funds). It is an exchange source, an
//! authority: the service revises the day's Shanghai bars with it after the close
//! ([`crate::markets::cna::revise`]) and `bars-refetch --source sse` rewrites past days with it;
//! it is never a source of the chain.
//!
//! ```text
//! GET {base_url}/600519?begin=-3&end=-1&select=date,open,high,low,close,volume,amount
//! User-Agent: <[markets.cna.source] user_agent>
//!
//! 200, server: nginx
//! {"code":"600519","total":12000,"begin":11998,"end":12000,
//!  "kline":[[20261116145500,1454.0000,1454.9300,1451.5600,1454.7000,216000,314056193], ...]}
//! ```
//!
//! | Answer | Outcome |
//! |---|---|
//! | 200, `code` the symbol asked for, `kline` holding rows, oldest first | [`FetchOutcome::Bars`] |
//! | 200, `kline` empty | [`FetchOutcome::Empty`] |
//! | 404 (an HTML page: the exchange does not know the code) | [`FetchOutcome::Unknown`] |
//! | A status of the breaker's `block_statuses` (403, 429, 456) | [`AnomalyKind::Blocked`] |
//! | Any other status; a body that is not the expected JSON, answers another code, or holds a row that does not parse; a timeout; a connection failure | the matching [`AnomalyKind`] |
//!
//! - **Plain HTTP**: the endpoint answers on port 32041 without TLS.
//! - **Request**: `begin` and `end` count back from the newest of the `total` bars the exchange
//!   keeps (12000): `begin=-(n+1)&end=-1` answers the newest `n` bars. A `begin` beyond the bars
//!   kept is refused (400), so `n` stays within 1 ..= [`SSE_MAX_BARS`] ([`mink_url`]).
//! - **Codes**: the six digits alone, under Shanghai's path: `000001` there is the SSE Composite
//!   Index, not the Shenzhen share. The source serves the Shanghai exchange only
//!   ([`CnaBarSource::serves`]); a request for another exchange is answered
//!   [`FetchOutcome::Unknown`] without being sent.
//! - **Rows**: `[end, open, high, low, close, volume, amount]` as numbers. The end is
//!   `YYYYMMDDHHMMSS` in Shanghai time; bars end 09:35 ... 11:30 and 13:05 ... 15:00 (48 a day).
//!   Prices carry four decimals (shares have two, funds three; [`super::normalize`] brings them
//!   to the instrument's scale). Volume is in shares on every board, STAR included. The amount is
//!   not used.
//! - **Completion**: during a session the newest row can be the bar in progress, labelled with
//!   its end; the `Date` header (nginx) is the source's clock ([`super::is_final`]), as for the
//!   other sources.
//!
//! The adapter needs nothing of the running service: a command can build it from the
//! configuration ([`SseMink::new`]) and pass its bars through [`super::normalize`].

use std::borrow::Cow;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use chrono::{NaiveDateTime, TimeZone};
use chrono_tz::Tz;
use kunlun_common::market::Exchange;
use reqwest::header::DATE;
use serde_json::Value;

use super::sina::{http_date_us, snippet, transport};
use super::{AnomalyKind, BarFetch, CnaBarSource, FetchOutcome, RawBar};
use crate::config::{SourceConfig, SourceKind};

/// Most 5-minute bars one request may ask for: the exchange keeps 12000 and `begin` counts one
/// further back than the bars answered.
pub const SSE_MAX_BARS: u32 = 11_999;
/// HTTP status of a code the exchange does not know.
const NOT_FOUND: u16 = 404;

/// Request URL for the newest `n` bars of `symbol` (six digits); `n` is kept within
/// 1 ..= [`SSE_MAX_BARS`].
pub fn mink_url(base_url: &str, symbol: &str, n: u32) -> String {
    format!(
        "{}/{symbol}?begin=-{}&end=-1&select=date,open,high,low,close,volume,amount",
        base_url.trim_end_matches('/'),
        n.clamp(1, SSE_MAX_BARS) + 1
    )
}

/// A bar's end (`20261116150000`, local time) as UTC unix microseconds.
pub fn parse_time(t: &Value, tz: &Tz) -> Result<i64, String> {
    let text = t
        .as_u64()
        .map(|v| v.to_string())
        .ok_or_else(|| format!("time {t} is not YYYYMMDDHHMMSS"))?;
    if text.len() != 14 {
        return Err(format!("time {text} is not YYYYMMDDHHMMSS"));
    }
    let local = NaiveDateTime::parse_from_str(&text, "%Y%m%d%H%M%S").map_err(|e| format!("time {text}: {e}"))?;
    tz.from_local_datetime(&local)
        .single()
        .map(|x| x.timestamp_micros())
        .ok_or_else(|| format!("time {text} is not a single instant in {tz}"))
}

/// A price cell as the decimal string its number stands for (`1454.93`, `4.058`).
fn price(v: &Value) -> Option<String> {
    v.as_number().map(ToString::to_string)
}

/// One row (`[end, open, high, low, close, volume, amount]`) as a raw bar.
pub fn parse_row(row: &Value, tz: &Tz) -> Result<RawBar, String> {
    let shown = || snippet(&row.to_string());
    let cells = row.as_array().ok_or_else(|| format!("row {} is not a list", shown()))?;
    if cells.len() < 6 {
        return Err(format!(
            "row {} has {} fields; at least 6 are expected",
            shown(),
            cells.len()
        ));
    }
    let px = |i: usize| price(&cells[i]).ok_or_else(|| format!("row {} has no number in field {i}", shown()));
    Ok(RawBar {
        bar_end_us: parse_time(&cells[0], tz)?,
        open: px(1)?,
        high: px(2)?,
        low: px(3)?,
        close: px(4)?,
        volume: cells[5]
            .as_u64()
            .ok_or_else(|| format!("row {} has no whole volume", shown()))?,
    })
}

/// Classify one answer to a request for `symbol` (see the module documentation).
pub fn classify(
    http_status: u16,
    body: &[u8],
    symbol: &str,
    block_statuses: &[u16],
    tz: &Tz,
    elapsed_ms: u32,
    server_now_us: Option<i64>,
) -> FetchOutcome {
    let text: Cow<'_, str> = match std::str::from_utf8(body) {
        Ok(s) => Cow::Borrowed(s),
        Err(_) => String::from_utf8_lossy(body),
    };
    if block_statuses.contains(&http_status) {
        return FetchOutcome::Anomaly {
            kind: AnomalyKind::Blocked(http_status),
            http_status,
            detail: snippet(&text),
        };
    }
    if http_status == NOT_FOUND {
        return FetchOutcome::Unknown { http_status };
    }
    if http_status != 200 {
        return FetchOutcome::Anomaly {
            kind: AnomalyKind::Status(http_status),
            http_status,
            detail: snippet(&text),
        };
    }
    let bad = |detail: String| FetchOutcome::Anomaly {
        kind: AnomalyKind::Body,
        http_status,
        detail,
    };
    let trimmed = text.trim();
    let answer: Value = match serde_json::from_str(trimmed) {
        Ok(v) => v,
        Err(e) => {
            return bad(format!("{e}: {}", snippet(trimmed)));
        }
    };
    if !answer.is_object() {
        return bad(format!("not an object: {}", snippet(trimmed)));
    }
    match answer.get("code").and_then(Value::as_str) {
        Some(code) if code == symbol => {}
        other => {
            return bad(format!("answer for code {other:?}, asked for {symbol:?}"));
        }
    }
    let Some(rows) = answer.get("kline").and_then(Value::as_array) else {
        return bad(format!("no kline list: {}", snippet(trimmed)));
    };
    if rows.is_empty() {
        return FetchOutcome::Empty { http_status };
    }
    match rows.iter().map(|r| parse_row(r, tz)).collect::<Result<Vec<_>, _>>() {
        Ok(bars) => FetchOutcome::Bars {
            bars,
            http_status,
            elapsed_ms,
            server_now_us,
        },
        Err(e) => bad(e),
    }
}

/// The SSE's 5-minute bar source over plain HTTP.
pub struct SseMink {
    client: reqwest::Client,
    base_url: String,
    block_statuses: Vec<u16>,
    tz: Tz,
}

impl SseMink {
    /// A source with the user agent of `[markets.cna.source]` and the endpoint of its `sse`
    /// section (whose request timeout bounds the connection), the blocking statuses of its
    /// breaker settings, and the market's time zone; each request is bounded by its own
    /// [`BarFetch::timeout_ms`]. Makes no request.
    pub fn new(source: &SourceConfig, block_statuses: &[u16], tz: Tz) -> Result<Self, String> {
        let timeout = Duration::from_millis(source.timeout_of(SourceKind::Sse).max(1));
        let client = reqwest::Client::builder()
            .user_agent(source.user_agent.clone())
            .timeout(timeout)
            .connect_timeout(timeout)
            .gzip(true)
            .build()
            .map_err(|e| format!("cannot build the HTTP client: {e}"))?;
        Ok(Self {
            client,
            base_url: source.sse.base_url.clone(),
            block_statuses: block_statuses.to_vec(),
            tz,
        })
    }
}

#[async_trait]
impl CnaBarSource for SseMink {
    fn name(&self) -> &'static str {
        "sse"
    }

    fn max_bars(&self) -> Option<u32> {
        Some(SSE_MAX_BARS)
    }

    fn serves(&self, exchange: Exchange) -> bool {
        exchange == Exchange::Sse
    }

    async fn fetch(&self, req: &BarFetch) -> FetchOutcome {
        if !self.serves(req.exchange) {
            return FetchOutcome::Unknown { http_status: 0 };
        }
        let url = mink_url(&self.base_url, &req.symbol, req.datalen);
        let started = Instant::now();
        let resp = match self
            .client
            .get(&url)
            .timeout(Duration::from_millis(req.timeout_ms.max(1)))
            .send()
            .await
        {
            Ok(r) => r,
            Err(e) => {
                return transport(&e, 0);
            }
        };
        let status = resp.status().as_u16();
        let server_now_us = resp
            .headers()
            .get(DATE)
            .and_then(|v| v.to_str().ok())
            .and_then(http_date_us);
        let body = match resp.bytes().await {
            Ok(b) => b,
            Err(e) => {
                return transport(&e, status);
            }
        };
        let elapsed_ms = u32::try_from(started.elapsed().as_millis()).unwrap_or(u32::MAX);
        classify(
            status,
            &body,
            &req.symbol,
            &self.block_statuses,
            &self.tz,
            elapsed_ms,
            server_now_us,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::super::{normalize, tests::rules};
    use super::*;
    use crate::config::SseEndpoint;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    // Answers in the exchange's shapes after the close (`server: nginx`):
    // sh600519_2         600519?begin=-3&end=-1: 14:55 and 15:00, prices with four decimals
    // sh510300_2         510300?begin=-3&end=-1: a fund, three real decimals written with four
    // sh688981_2         688981?begin=-3&end=-1: STAR, volume in shares
    // empty_600000       a known code without bars: an empty kline
    // unknown_699999     699999 (no such instrument): 404 with nginx's HTML page
    const STOCK: &str = include_str!("../../../../tests/fixtures/sse/sh600519_2.json");
    const ETF: &str = include_str!("../../../../tests/fixtures/sse/sh510300_2.json");
    const STAR: &str = include_str!("../../../../tests/fixtures/sse/sh688981_2.json");
    const EMPTY: &str = include_str!("../../../../tests/fixtures/sse/empty_600000.json");
    const UNKNOWN: &str = include_str!("../../../../tests/fixtures/sse/unknown_699999.html");
    /// A `Date` header after the close of 2026-11-16 (15:16:28 in Shanghai).
    const DATE_1516: &str = "Mon, 16 Nov 2026 07:16:28 GMT";

    const BLOCK: [u16; 3] = [403, 429, 456];

    fn tz() -> Tz {
        "Asia/Shanghai".parse().unwrap()
    }

    /// Shanghai wall time as UTC microseconds.
    fn sh(y: i32, mo: u32, d: u32, h: u32, mi: u32, s: u32) -> i64 {
        tz().with_ymd_and_hms(y, mo, d, h, mi, s)
            .single()
            .unwrap()
            .timestamp_micros()
    }

    fn bars_of(o: FetchOutcome) -> Vec<RawBar> {
        match o {
            FetchOutcome::Bars { bars, .. } => bars,
            other => panic!("expected bars, got {other:?}"),
        }
    }

    fn c(status: u16, body: &str, symbol: &str) -> FetchOutcome {
        classify(status, body.as_bytes(), symbol, &BLOCK, &tz(), 7, None)
    }

    #[test]
    fn urls_count_back_from_the_newest_bar() {
        assert_eq!(mink_url("http://example.invalid:32041/v1/sh1/mink", "600519", 2), "http://example.invalid:32041/v1/sh1/mink/600519?begin=-3&end=-1&select=date,open,high,low,close,volume,amount");
        assert_eq!(
            mink_url("http://x/mink/", "688981", 48),
            "http://x/mink/688981?begin=-49&end=-1&select=date,open,high,low,close,volume,amount"
        );
        assert!(
            mink_url("http://x/mink", "600519", 50_000).contains("begin=-12000&end=-1"),
            "never beyond the bars the exchange keeps"
        );
        assert!(mink_url("http://x/mink", "600519", 0).contains("begin=-2&end=-1"));
    }

    #[test]
    fn times_are_the_bar_ends_in_shanghai() {
        assert_eq!(
            parse_time(&Value::from(20_261_116_150_000u64), &tz()),
            Ok(sh(2026, 11, 16, 15, 0, 0))
        );
        assert_eq!(
            parse_time(&Value::from(20_261_116_093_500u64), &tz()),
            Ok(sh(2026, 11, 16, 9, 35, 0))
        );
        for bad in [
            Value::from(202_611_161_500u64),
            Value::from("20261116150000"),
            Value::from(20_261_316_150_000u64),
            Value::from(-1),
        ] {
            assert!(parse_time(&bad, &tz()).is_err(), "{bad}");
        }
    }

    /// The recorded shapes: a share, a fund and a STAR share; prices as the numbers stand for,
    /// volume in shares.
    #[test]
    fn classifies_recorded_answers() {
        let bars = bars_of(c(200, STOCK, "600519"));
        assert_eq!(bars.len(), 2);
        assert_eq!(
            bars[1],
            RawBar {
                bar_end_us: sh(2026, 11, 16, 15, 0, 0),
                open: "1453.0".into(),
                high: "1454.79".into(),
                low: "1452.07".into(),
                close: "1453.9".into(),
                volume: 175_600,
            }
        );
        assert_eq!(
            (bars[0].bar_end_us, bars[0].high.as_str(), bars[0].volume),
            (sh(2026, 11, 16, 14, 55, 0), "1454.93", 216_000)
        );
        assert!(
            bars.windows(2).all(|w| w[0].bar_end_us < w[1].bar_end_us),
            "oldest first"
        );
        let etf = bars_of(c(200, ETF, "510300"));
        assert_eq!(
            (etf[0].open.as_str(), etf[0].close.as_str(), etf[0].volume),
            ("4.056", "4.058", 72_412_300)
        );
        let star = bars_of(c(200, STAR, "688981"));
        assert_eq!(
            star.iter().map(|b| b.volume).collect::<Vec<_>>(),
            [1_865_107, 1_251_953],
            "STAR counts shares too"
        );
    }

    /// An empty kline, the 404 page, and the ways an answer can go wrong.
    #[test]
    fn classifies_empty_unknown_and_anomalies() {
        assert_eq!(c(200, EMPTY, "600000"), FetchOutcome::Empty { http_status: 200 });
        assert_eq!(c(404, UNKNOWN, "699999"), FetchOutcome::Unknown { http_status: 404 });
        for (status, kind) in [
            (403, AnomalyKind::Blocked(403)),
            (456, AnomalyKind::Blocked(456)),
            (400, AnomalyKind::Status(400)),
            (502, AnomalyKind::Status(502)),
        ] {
            match c(status, "<html>Bad Gateway</html>", "600519") {
                FetchOutcome::Anomaly {
                    kind: k,
                    http_status,
                    detail,
                } => assert_eq!(
                    (k, http_status, detail.as_str()),
                    (kind, status, "<html>Bad Gateway</html>")
                ),
                other => panic!("{status}: {other:?}"),
            }
        }
        for body in [
            UNKNOWN,
            "",
            "[]",
            r#"{"code":"600519","total":12000}"#,
            r#"{"code":"000001","kline":[[20261116150000,3602.45,3603.1,3600.2,3601.0,1,2]]}"#,
            r#"{"kline":[[20261116150000,10.0,10.1,9.9,10.0,1,2]]}"#,
            r#"{"code":"600519","kline":{}}"#,
            r#"{"code":"600519","kline":[[20261116150000,10.0,10.1,9.9,10.0]]}"#,
            r#"{"code":"600519","kline":[["20261116150000",10.0,10.1,9.9,10.0,1,2]]}"#,
            r#"{"code":"600519","kline":[[20261116150000,"10.00",10.1,9.9,10.0,1,2]]}"#,
            r#"{"code":"600519","kline":[[20261116150000,10.0,10.1,9.9,10.0,1.5,2]]}"#,
            r#"{"code":"600519","kline":[[20261116150000,10.0,10.1,9.9,10.0,-1,2]]}"#,
            r#"{"code":"600519","kline":[20261116150000]}"#,
        ] {
            assert!(
                matches!(
                    c(200, body, "600519"),
                    FetchOutcome::Anomaly {
                        kind: AnomalyKind::Body,
                        http_status: 200,
                        ..
                    }
                ),
                "{body}"
            );
        }
        // The answer for another code is never taken for the symbol asked for.
        match c(200, STOCK, "600000") {
            FetchOutcome::Anomaly {
                kind: AnomalyKind::Body,
                detail,
                ..
            } => assert!(detail.contains("asked for \"600000\""), "{detail}"),
            other => panic!("{other:?}"),
        }
        assert!(matches!(
            classify(200, &[0xC4, 0xE3], "600519", &BLOCK, &tz(), 0, None),
            FetchOutcome::Anomaly {
                kind: AnomalyKind::Body,
                ..
            }
        ));
    }

    /// Completion by the source's clock, and the instrument's scale: four written decimals come to
    /// two for a share and three for a fund; a fund at the share scale keeps its third decimal.
    #[test]
    fn normalization_brings_the_four_decimals_to_the_instrument() {
        let r = rules();
        let bars = bars_of(c(200, STOCK, "600519"));
        let at_1458 = sh(2026, 11, 16, 14, 58, 0);
        assert_eq!(
            bars.iter()
                .map(|b| normalize(b, &r, at_1458).unwrap().bar.is_final)
                .collect::<Vec<_>>(),
            [true, false],
            "the 15:00 bar is forming at 14:58"
        );
        let after = http_date_us(DATE_1516).unwrap();
        let n = normalize(&bars[1], &r, after).unwrap();
        assert_eq!(
            (
                n.bar.open.as_str(),
                n.bar.high.as_str(),
                n.bar.low.as_str(),
                n.bar.close.as_str(),
                n.bar.volume
            ),
            ("1453.00", "1454.79", "1452.07", "1453.90", 175_600)
        );
        assert!(n.bar.is_final && n.trading_day == 20261116 && !n.scale_mismatch);
        let etf = bars_of(c(200, ETF, "510300"));
        let fund = super::super::BarRules {
            price_scale: 3,
            ..rules()
        };
        let f = normalize(&etf[1], &fund, after).unwrap();
        assert_eq!(
            (
                f.bar.open.as_str(),
                f.bar.high.as_str(),
                f.bar.close.as_str(),
                f.scale_mismatch
            ),
            ("4.058", "4.060", "4.058", false)
        );
        assert!(
            normalize(&etf[1], &r, after).unwrap().scale_mismatch,
            "a fund missing from the instrument file keeps its third decimal"
        );
    }

    #[tokio::test]
    async fn fetches_over_plain_http_and_serves_shanghai_only() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut req = vec![0u8; 4096];
            let n = sock.read(&mut req).await.unwrap();
            let head = format!(
                "HTTP/1.1 200 OK\r\nServer: nginx\r\nDate: {DATE_1516}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                STAR.len()
            );
            sock.write_all(head.as_bytes()).await.unwrap();
            sock.write_all(STAR.as_bytes()).await.unwrap();
            String::from_utf8_lossy(&req[..n]).to_string()
        });
        let source = SourceConfig {
            sse: SseEndpoint {
                base_url: format!("http://{addr}/v1/sh1/mink"),
                ..SseEndpoint::default()
            },
            ..SourceConfig::default()
        };
        let sse = SseMink::new(&source, &BLOCK, tz()).unwrap();
        assert_eq!((sse.name(), sse.max_bars()), ("sse", Some(SSE_MAX_BARS)));
        assert!(sse.serves(Exchange::Sse) && !sse.serves(Exchange::Szse));
        let req = BarFetch {
            symbol: "688981".into(),
            exchange: Exchange::Sse,
            period_s: 300,
            datalen: 2,
            timeout_ms: 5_000,
        };
        match sse.fetch(&req).await {
            FetchOutcome::Bars {
                bars,
                http_status: 200,
                server_now_us,
                ..
            } => {
                assert_eq!(
                    bars.iter().map(|b| b.volume).collect::<Vec<_>>(),
                    [1_865_107, 1_251_953]
                );
                assert_eq!(server_now_us, Some(sh(2026, 11, 16, 15, 16, 28)));
            }
            other => panic!("{other:?}"),
        }
        let request = server.await.unwrap();
        assert!(
            request.starts_with(
                "GET /v1/sh1/mink/688981?begin=-3&end=-1&select=date,open,high,low,close,volume,amount HTTP/1.1"
            ),
            "{request}"
        );
        assert!(
            request
                .to_ascii_lowercase()
                .contains(&format!("user-agent: kunlun-quote/{}", env!("CARGO_PKG_VERSION"))),
            "{request}"
        );
        // A Shenzhen symbol is never sent: the same digits are another instrument there.
        let sz = BarFetch {
            symbol: "000001".into(),
            exchange: Exchange::Szse,
            ..req.clone()
        };
        assert_eq!(sse.fetch(&sz).await, FetchOutcome::Unknown { http_status: 0 });
        // Nothing listens any more: a connection anomaly.
        match sse.fetch(&req).await {
            FetchOutcome::Anomaly {
                kind, http_status: 0, ..
            } => assert!(matches!(kind, AnomalyKind::Connect | AnomalyKind::Timeout), "{kind:?}"),
            other => panic!("expected an anomaly, got {other:?}"),
        }
    }
}
