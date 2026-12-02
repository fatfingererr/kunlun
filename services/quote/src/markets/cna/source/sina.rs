//! The JSON bar format of Sina's K-line endpoint, which the `file` source reads as well
//! ([`classify`]), the HTTP helpers every HTTP source shares ([`http_date_us`], [`snippet`],
//! [`transport`]), and, with the cargo feature `cn-vendor-sources`, `SinaKline`: A-share
//! 5-minute bars from the endpoint, one symbol per request.
//!
//! ```text
//! GET {base_url}?symbol=sh600519&scale=5&ma=no&datalen=3
//! User-Agent: <[markets.cna.source] user_agent>
//! Referer: <[markets.cna.source.sina] referer>
//!
//! 200, content-type: application/json; charset=gbk
//! [{"day":"2026-10-30 14:55:00","open":"10.010","high":"10.040","low":"10.000","close":"10.040","volume":"4761750"}, ...]
//! ```
//!
//! | Answer | Outcome |
//! |---|---|
//! | 200 with a JSON array of bars, oldest first | [`FetchOutcome::Bars`] |
//! | 200 with the literal `null` (the source does not know the symbol) | [`FetchOutcome::Unknown`] |
//! | 200 with `[]` | [`FetchOutcome::Empty`] |
//! | A status of `[markets.cna.breaker] block_statuses` (403, 429, 456) | [`AnomalyKind::Blocked`] |
//! | Any other status; a body that is neither; a timeout; a connection failure | the matching [`AnomalyKind`] |
//!
//! - **Codes**: the source code is a two-letter prefix plus the six digits; the prefix comes from
//!   the instrument's exchange (`sse` -> `sh`, `szse` -> `sz`), never from the digits, because the
//!   same digits can be two different instruments (`sh000001` is an index, `sz000001` a bank).
//!   The source also serves `bj` (Beijing), which kunlun does not trade ([`SinaMarket`]).
//! - **Times**: `day` is the bar's **end** in Shanghai local time (`09:35:00` covers 09:30 to
//!   09:35); it becomes UTC microseconds.
//! - **Prices** are three-decimal strings, passed on as written ([`super::normalize`] brings them to
//!   the instrument's scale). **Volume** is in shares (fund units for ETFs): the 48 bars of a day
//!   add up to the day's total volume.
//! - **Completion**: the source marks no bar as forming; its own clock (the `Date` header) decides
//!   ([`super::is_final`]). The last bar of an answer during a session is usually still forming.
//! - **Body encoding**: the header declares GBK but bar answers are ASCII; the body is read as
//!   UTF-8, lossily when it is not.
//! - **How the bars are built**: from periodic snapshots. A bar's first point is the price at the
//!   bar start (about the previous close), so its open, high and low include that price, and the
//!   first bar after the midday break includes the 11:30 price. Bars therefore reach slightly
//!   further than the exchange's own bars (the `tencent` and `eastmoney` sources), which is
//!   why this source is the last fallback.
//! - **Depth**: at most 5,025 bars per symbol (`SINA_MAX_BARS`); a larger `datalen` is answered
//!   with those.

use std::borrow::Cow;
#[cfg(feature = "cn-vendor-sources")]
use std::time::{Duration, Instant};

#[cfg(feature = "cn-vendor-sources")]
use async_trait::async_trait;
use chrono::{DateTime, NaiveDateTime, TimeZone};
use chrono_tz::Tz;
use kunlun_common::market::Exchange;
#[cfg(feature = "cn-vendor-sources")]
use reqwest::header::{HeaderMap, HeaderValue, DATE, REFERER};
use serde::Deserialize;

use super::{AnomalyKind, FetchOutcome, RawBar};
#[cfg(feature = "cn-vendor-sources")]
use super::{BarFetch, CnaBarSource};
#[cfg(feature = "cn-vendor-sources")]
use crate::config::{SourceConfig, SourceKind};

/// Longest detail kept from an unexpected body.
const DETAIL_CHARS: usize = 120;
/// Most 5-minute bars the endpoint serves for one symbol (about 105 trading days).
#[cfg(feature = "cn-vendor-sources")]
pub const SINA_MAX_BARS: u32 = 5_025;

/// Exchange prefix of a source code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SinaMarket {
    /// Shanghai (`sh`).
    Sh,
    /// Shenzhen (`sz`).
    Sz,
    /// Beijing (`bj`); not traded by kunlun.
    Bj,
}

impl SinaMarket {
    /// The kunlun exchange; `None` for Beijing.
    pub const fn exchange(self) -> Option<Exchange> {
        match self {
            SinaMarket::Sh => Some(Exchange::Sse),
            SinaMarket::Sz => Some(Exchange::Szse),
            SinaMarket::Bj => None,
        }
    }
}

/// Source code of a kunlun symbol on `exchange`.
pub fn sina_code(exchange: Exchange, symbol: &str) -> String {
    let prefix = match exchange {
        Exchange::Sse => "sh",
        Exchange::Szse => "sz",
    };
    format!("{prefix}{symbol}")
}

/// Split a source code into its prefix and six digits.
pub fn parse_code(code: &str) -> Option<(SinaMarket, &str)> {
    if code.len() != 8 || !code.is_ascii() {
        return None;
    }
    let (prefix, digits) = code.split_at(2);
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let market = match prefix {
        "sh" => SinaMarket::Sh,
        "sz" => SinaMarket::Sz,
        "bj" => SinaMarket::Bj,
        _ => {
            return None;
        }
    };
    Some((market, digits))
}

/// Request URL for the newest `datalen` bars of `code` with `period_s`-second bars.
#[cfg(feature = "cn-vendor-sources")]
pub fn kline_url(base_url: &str, code: &str, period_s: u32, datalen: u32) -> String {
    format!(
        "{base_url}?symbol={code}&scale={}&ma=no&datalen={datalen}",
        period_s / 60
    )
}

/// An HTTP `Date` header value (`Mon, 02 Nov 2026 01:36:40 GMT`) as UTC unix microseconds.
pub fn http_date_us(value: &str) -> Option<i64> {
    DateTime::parse_from_rfc2822(value.trim())
        .ok()
        .map(|t| t.timestamp_micros())
}

/// A bar's `day` (local time of its end) as UTC unix microseconds.
pub fn parse_day(day: &str, tz: &Tz) -> Result<i64, String> {
    let local =
        NaiveDateTime::parse_from_str(day.trim(), "%Y-%m-%d %H:%M:%S").map_err(|e| format!("day {day:?}: {e}"))?;
    tz.from_local_datetime(&local)
        .single()
        .map(|t| t.timestamp_micros())
        .ok_or_else(|| format!("day {day:?} is not a single instant in {tz}"))
}

/// A volume string: whole shares, optionally written with a zero fraction (`"1225200.000"`).
pub fn parse_volume(s: &str) -> Result<u64, String> {
    let s = s.trim();
    let (whole, frac) = s.split_once('.').unwrap_or((s, ""));
    if whole.is_empty() || !whole.bytes().all(|b| b.is_ascii_digit()) || !frac.bytes().all(|b| b == b'0') {
        return Err(format!("volume {s:?} is not a whole number"));
    }
    whole.parse::<u64>().map_err(|e| format!("volume {s:?}: {e}"))
}

#[derive(Debug, Deserialize)]
struct SinaBar {
    day: String,
    open: String,
    high: String,
    low: String,
    close: String,
    volume: String,
}

impl SinaBar {
    fn to_raw(&self, tz: &Tz) -> Result<RawBar, String> {
        Ok(RawBar {
            bar_end_us: parse_day(&self.day, tz)?,
            open: self.open.clone(),
            high: self.high.clone(),
            low: self.low.clone(),
            close: self.close.clone(),
            volume: parse_volume(&self.volume)?,
        })
    }
}

/// The first characters of an unexpected body, for logs.
pub fn snippet(text: &str) -> String {
    text.chars().take(DETAIL_CHARS).collect()
}

/// Classify one answer (see the module documentation).
pub fn classify(
    http_status: u16,
    body: &[u8],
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
    if http_status != 200 {
        return FetchOutcome::Anomaly {
            kind: AnomalyKind::Status(http_status),
            http_status,
            detail: snippet(&text),
        };
    }
    let trimmed = text.trim();
    if trimmed == "null" {
        return FetchOutcome::Unknown { http_status };
    }
    match serde_json::from_str::<Vec<SinaBar>>(trimmed) {
        Ok(bars) if bars.is_empty() => FetchOutcome::Empty { http_status },
        Ok(bars) => match bars.iter().map(|b| b.to_raw(tz)).collect::<Result<Vec<_>, _>>() {
            Ok(bars) => FetchOutcome::Bars {
                bars,
                http_status,
                elapsed_ms,
                server_now_us,
            },
            Err(e) => FetchOutcome::Anomaly {
                kind: AnomalyKind::Body,
                http_status,
                detail: e,
            },
        },
        Err(e) => FetchOutcome::Anomaly {
            kind: AnomalyKind::Body,
            http_status,
            detail: format!("{e}: {}", snippet(trimmed)),
        },
    }
}

/// The K-line source over HTTPS.
#[cfg(feature = "cn-vendor-sources")]
pub struct SinaKline {
    client: reqwest::Client,
    base_url: String,
    block_statuses: Vec<u16>,
    tz: Tz,
}

#[cfg(feature = "cn-vendor-sources")]
impl SinaKline {
    /// A source with the headers and endpoint of `source` (`[markets.cna.source]` and its `sina`
    /// section, whose request timeout bounds the connection), the blocking statuses of its
    /// breaker, and the market's time zone; each request is bounded by its own
    /// [`BarFetch::timeout_ms`]. Makes no request.
    pub fn new(source: &SourceConfig, block_statuses: &[u16], tz: Tz) -> Result<Self, String> {
        let mut headers = HeaderMap::new();
        if !source.sina.referer.is_empty() {
            let v = HeaderValue::from_str(&source.sina.referer)
                .map_err(|e| format!("[markets.cna.source.sina] referer: {e}"))?;
            headers.insert(REFERER, v);
        }
        let timeout = Duration::from_millis(source.timeout_of(SourceKind::Sina).max(1));
        let client = reqwest::Client::builder()
            .user_agent(source.user_agent.clone())
            .default_headers(headers)
            .timeout(timeout)
            .connect_timeout(timeout)
            .gzip(true)
            .build()
            .map_err(|e| format!("cannot build the HTTP client: {e}"))?;
        Ok(Self {
            client,
            base_url: source.sina.base_url.clone(),
            block_statuses: block_statuses.to_vec(),
            tz,
        })
    }
}

/// The outcome of a request that failed in transport: a timeout or a connection anomaly.
pub fn transport(e: &reqwest::Error, http_status: u16) -> FetchOutcome {
    let kind = if e.is_timeout() {
        AnomalyKind::Timeout
    } else {
        AnomalyKind::Connect
    };
    FetchOutcome::Anomaly {
        kind,
        http_status,
        detail: e.to_string(),
    }
}

#[cfg(feature = "cn-vendor-sources")]
#[async_trait]
impl CnaBarSource for SinaKline {
    fn name(&self) -> &'static str {
        "sina"
    }

    fn max_bars(&self) -> Option<u32> {
        Some(SINA_MAX_BARS)
    }

    async fn fetch(&self, req: &BarFetch) -> FetchOutcome {
        let url = kline_url(
            &self.base_url,
            &sina_code(req.exchange, &req.symbol),
            req.period_s,
            req.datalen,
        );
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
        classify(status, &body, &self.block_statuses, &self.tz, elapsed_ms, server_now_us)
    }
}

#[cfg(test)]
mod tests {
    use super::super::{normalize, tests::rules};
    use super::*;
    #[cfg(feature = "cn-vendor-sources")]
    use crate::config::SinaEndpoint;
    #[cfg(feature = "cn-vendor-sources")]
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    // Answers recorded on 2026-11-02 (UTC request time, `Date` header of the answer):
    // sh600000_preopen   00:46:47Z  symbol=sh600000&datalen=5, before the open
    // sz000001_50        00:47:04Z  symbol=sz000001&datalen=50: the last 48 bars are all of 2026-10-30
    // null_symbol        00:47:16Z  symbol=sh699999 (no such instrument)
    // bj920002           00:47:22Z  symbol=bj920002&datalen=2
    // sh600000_0936      01:36:40Z  datalen=4, during the 09:35-09:40 bar
    // sh600000_0940      01:40:42Z  datalen=4, 42 s after the 09:40 bar ended
    // sz000001_1119      03:19:44Z  datalen=30
    const PREOPEN: &str = include_str!("../../../../tests/fixtures/sina/sh600000_preopen.json");
    const SZ_50: &str = include_str!("../../../../tests/fixtures/sina/sz000001_50.json");
    const NULL: &str = include_str!("../../../../tests/fixtures/sina/null_symbol.json");
    const BJ: &str = include_str!("../../../../tests/fixtures/sina/bj920002.json");
    const AT_0936: &str = include_str!("../../../../tests/fixtures/sina/sh600000_0936.json");
    const AT_0940: &str = include_str!("../../../../tests/fixtures/sina/sh600000_0940.json");
    const AT_1119: &str = include_str!("../../../../tests/fixtures/sina/sz000001_1119.json");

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

    fn bars_of(o: FetchOutcome) -> (Vec<RawBar>, Option<i64>) {
        match o {
            FetchOutcome::Bars {
                bars, server_now_us, ..
            } => (bars, server_now_us),
            other => panic!("expected bars, got {other:?}"),
        }
    }

    #[test]
    fn codes_follow_the_exchange() {
        assert_eq!(sina_code(Exchange::Sse, "600519"), "sh600519");
        assert_eq!(sina_code(Exchange::Szse, "000001"), "sz000001");
        assert_eq!(
            sina_code(Exchange::Sse, "000001"),
            "sh000001",
            "the same digits on another exchange are another instrument"
        );
        assert_eq!(parse_code("sh600519"), Some((SinaMarket::Sh, "600519")));
        assert_eq!(
            parse_code("sz000001").map(|(m, _)| m.exchange()),
            Some(Some(Exchange::Szse))
        );
        assert_eq!(parse_code("bj920002"), Some((SinaMarket::Bj, "920002")));
        assert_eq!(SinaMarket::Bj.exchange(), None, "Beijing is not traded");
        for bad in ["xx600519", "sh60051", "sh60051a", "SH600519", "sh6005190"] {
            assert_eq!(parse_code(bad), None, "{bad}");
        }
    }

    #[cfg(feature = "cn-vendor-sources")]
    #[test]
    fn request_urls() {
        assert_eq!(
            kline_url("https://example.invalid/kline", "sh600000", 300, 5),
            "https://example.invalid/kline?symbol=sh600000&scale=5&ma=no&datalen=5"
        );
    }

    #[test]
    fn dates_days_and_volumes() {
        assert_eq!(
            http_date_us("Mon, 02 Nov 2026 01:36:40 GMT"),
            Some(sh(2026, 11, 2, 9, 36, 40))
        );
        assert_eq!(http_date_us("yesterday"), None);
        assert_eq!(
            parse_day("2026-10-30 15:00:00", &tz()),
            Ok(1_793_343_600_000_000),
            "15:00 Shanghai is 07:00 UTC"
        );
        assert!(parse_day("2026-10-30 15:00", &tz()).is_err());
        assert_eq!(parse_volume("1225200"), Ok(1_225_200));
        assert_eq!(parse_volume("1225200.000"), Ok(1_225_200));
        for bad in ["", "12.5", "-3", "1e3", "abc"] {
            assert!(parse_volume(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn classifies_answers() {
        let tz = tz();
        let c = |status, body: &str| classify(status, body.as_bytes(), &BLOCK, &tz, 7, None);
        let (bars, _) = bars_of(c(200, PREOPEN));
        assert_eq!(bars.len(), 5);
        assert_eq!(
            bars[0],
            RawBar {
                bar_end_us: sh(2026, 10, 30, 14, 40, 0),
                open: "9.990".into(),
                high: "10.000".into(),
                low: "9.980".into(),
                close: "9.990".into(),
                volume: 1_225_200,
            }
        );
        assert_eq!(bars[4].bar_end_us, sh(2026, 10, 30, 15, 0, 0));
        assert_eq!(c(200, NULL), FetchOutcome::Unknown { http_status: 200 });
        assert_eq!(c(200, " null\n"), FetchOutcome::Unknown { http_status: 200 });
        assert_eq!(c(200, "[]"), FetchOutcome::Empty { http_status: 200 });
        assert_eq!(bars_of(c(200, BJ)).0.len(), 2, "the source serves Beijing too");
        for (status, kind) in [
            (403, AnomalyKind::Blocked(403)),
            (429, AnomalyKind::Blocked(429)),
            (456, AnomalyKind::Blocked(456)),
            (503, AnomalyKind::Status(503)),
        ] {
            match c(status, "Forbidden") {
                FetchOutcome::Anomaly {
                    kind: k,
                    http_status,
                    detail,
                } => assert_eq!((k, http_status, detail.as_str()), (kind, status, "Forbidden")),
                other => panic!("{status}: {other:?}"),
            }
        }
        for body in [
            "<html>301 Moved Permanently</html>",
            "{\"day\":1}",
            r#"[{"day":"soon","open":"1","high":"1","low":"1","close":"1","volume":"1"}]"#,
            r#"[{"day":"2026-10-30 15:00:00","open":"1"}]"#,
        ] {
            assert!(
                matches!(
                    c(200, body),
                    FetchOutcome::Anomaly {
                        kind: AnomalyKind::Body,
                        ..
                    }
                ),
                "{body}"
            );
        }
        // A body that is not UTF-8 is read lossily and judged like any other.
        assert!(matches!(
            classify(200, &[0xC4, 0xE3], &BLOCK, &tz, 0, None),
            FetchOutcome::Anomaly {
                kind: AnomalyKind::Body,
                ..
            }
        ));
    }

    /// The volume unit is the share: the 48 bars of 2026-10-30 add up to that day's total volume
    /// of sz000001 (186,424,507 shares, from the real-time quote of the same day).
    #[test]
    fn volume_is_in_shares() {
        let (bars, _) = bars_of(classify(200, SZ_50.as_bytes(), &BLOCK, &tz(), 0, None));
        assert_eq!(bars.len(), 50);
        let r = rules();
        let server_now = http_date_us("Mon, 02 Nov 2026 00:47:04 GMT").unwrap();
        let day: Vec<_> = bars
            .iter()
            .map(|b| normalize(b, &r, server_now).unwrap())
            .filter(|n| n.trading_day == 20261030)
            .collect();
        assert_eq!(day.len(), 48);
        assert_eq!(day.iter().map(|n| n.bar.volume).sum::<u64>(), 186_424_507);
        assert!(day.iter().all(|n| n.bar.is_final && !n.scale_mismatch));
        // Odd lots show up: the unit is not the 100-share lot.
        assert_eq!(day.iter().filter(|n| n.bar.volume % 100 != 0).count(), 19);
        let (later, _) = bars_of(classify(200, AT_1119.as_bytes(), &BLOCK, &tz(), 0, None));
        assert_eq!(later.len(), 30);
    }

    /// Completion by the source's clock: the bar the answer was given in is still forming; the bar
    /// that ended more than 30 s before the answer is complete; a complete bar does not change.
    #[test]
    fn completion_by_the_date_header() {
        let r = rules();
        let at_0936 = http_date_us("Mon, 02 Nov 2026 01:36:40 GMT").unwrap();
        let (b1, _) = bars_of(classify(200, AT_0936.as_bytes(), &BLOCK, &tz(), 0, Some(at_0936)));
        let n1: Vec<_> = b1.iter().map(|b| normalize(b, &r, at_0936).unwrap()).collect();
        assert_eq!(n1[2].bar.bar_end_us, sh(2026, 11, 2, 9, 35, 0));
        assert!(n1[2].bar.is_final);
        assert_eq!(
            (n1[3].bar.bar_end_us, n1[3].bar.is_final, n1[3].bar.volume),
            (sh(2026, 11, 2, 9, 40, 0), false, 1_777_600)
        );
        let at_0940 = http_date_us("Mon, 02 Nov 2026 01:40:42 GMT").unwrap();
        let (b2, _) = bars_of(classify(200, AT_0940.as_bytes(), &BLOCK, &tz(), 0, Some(at_0940)));
        let n2: Vec<_> = b2.iter().map(|b| normalize(b, &r, at_0940).unwrap()).collect();
        assert_eq!(
            (
                n2[2].bar.bar_end_us,
                n2[2].bar.is_final,
                n2[2].bar.volume,
                n2[2].bar.low.as_str()
            ),
            (sh(2026, 11, 2, 9, 40, 0), true, 4_839_000, "10.03")
        );
        assert_eq!(
            (n2[3].bar.bar_end_us, n2[3].bar.is_final),
            (sh(2026, 11, 2, 9, 45, 0), false)
        );
        assert_eq!(
            n1[2].bar, n2[1].bar,
            "the complete 09:35 bar is the same in both answers"
        );
        // The local clock ran about 50 s ahead of the source: 20 s after the 09:40 bar ended by
        // the source's clock the bar is still forming, while the local clock would call it complete.
        let source_now = sh(2026, 11, 2, 9, 40, 20);
        assert!(!normalize(&b2[2], &r, source_now).unwrap().bar.is_final);
        assert!(normalize(&b2[2], &r, source_now + 50_000_000).unwrap().bar.is_final);
    }

    #[cfg(feature = "cn-vendor-sources")]
    #[tokio::test]
    async fn fetches_over_http_from_a_local_stub() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut req = vec![0u8; 4096];
            let n = sock.read(&mut req).await.unwrap();
            let head = format!(
                "HTTP/1.1 200 OK\r\nDate: Mon, 02 Nov 2026 01:36:40 GMT\r\nContent-Type: application/json; charset=gbk\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                AT_0936.len()
            );
            sock.write_all(head.as_bytes()).await.unwrap();
            sock.write_all(AT_0936.as_bytes()).await.unwrap();
            String::from_utf8_lossy(&req[..n]).to_string()
        });
        let source = SourceConfig {
            sina: SinaEndpoint {
                base_url: format!("http://{addr}/kline"),
                referer: "https://example.invalid/".into(),
                ..SinaEndpoint::default()
            },
            request_timeout_ms: 5_000,
            ..SourceConfig::default()
        };
        let sina = SinaKline::new(&source, &BLOCK, tz()).unwrap();
        assert_eq!((sina.name(), sina.max_bars()), ("sina", Some(SINA_MAX_BARS)));
        let req = BarFetch {
            symbol: "600000".into(),
            exchange: Exchange::Sse,
            period_s: 300,
            datalen: 4,
            timeout_ms: 5_000,
        };
        let (bars, server_now) = bars_of(sina.fetch(&req).await);
        assert_eq!(bars.len(), 4);
        assert_eq!(server_now, Some(sh(2026, 11, 2, 9, 36, 40)));
        let request = server.await.unwrap();
        assert!(
            request.starts_with("GET /kline?symbol=sh600000&scale=5&ma=no&datalen=4 HTTP/1.1"),
            "{request}"
        );
        let lower = request.to_ascii_lowercase();
        assert!(lower.contains("referer: https://example.invalid/"), "{request}");
        assert!(
            lower.contains(&format!("user-agent: kunlun-quote/{}", env!("CARGO_PKG_VERSION"))),
            "the default user agent names the service: {request}"
        );
        // Nothing listens on the port any more: a connection anomaly.
        match sina.fetch(&req).await {
            FetchOutcome::Anomaly {
                kind, http_status: 0, ..
            } => assert!(matches!(kind, AnomalyKind::Connect | AnomalyKind::Timeout), "{kind:?}"),
            other => panic!("expected an anomaly, got {other:?}"),
        }
    }
}
