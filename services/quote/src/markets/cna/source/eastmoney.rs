//! [`EastmoneyKline`]: A-share 5-minute bars from Eastmoney's K-line endpoint, one symbol per
//! request. Its bars are the exchange's own 5-minute bars, unlike those of [`super::sina`], which
//! are built from periodic snapshots.
//!
//! ```text
//! GET {base_url}?secid=1.600519&klt=5&fqt=0&lmt=3&end=20500101&fields1=f1,f2,f3&fields2=f51,f52,f53,f54,f55,f56,f57
//! User-Agent: <[markets.cna.source] user_agent>
//! Referer: <[markets.cna.source.eastmoney] referer>
//!
//! 200, content-type: application/json; charset=UTF-8
//! {"rc":0,"data":{"code":"600519","market":1,"name":"...","klines":["2026-11-03 13:05,1454.00,1457.48,1457.48,1452.01,1146,166858627.00", ...]}}
//! ```
//!
//! | Answer | Outcome |
//! |---|---|
//! | 200 with `data.klines` holding bars, oldest first | [`FetchOutcome::Bars`] |
//! | 200 with `"data": null` and `rc` 0 or 100, or with no `klines`: the source does not know the symbol | [`FetchOutcome::Unknown`] |
//! | 200 with `"data": null` and any other `rc` | [`AnomalyKind::Body`] |
//! | A status of `[markets.cna.breaker] block_statuses` (403, 429, 456) | [`AnomalyKind::Blocked`] |
//! | Any other status; a body that is not the expected JSON or answers for another code; a timeout; a connection failure | the matching [`AnomalyKind`] |
//!
//! - **Codes**: `secid` is `<market>.<six digits>`, market `1` for Shanghai and `0` for Shenzhen
//!   (Beijing codes such as `920002` are served under `0` too; kunlun does not trade them). The
//!   market comes from the instrument's exchange, never from the digits ([`secid`]).
//! - **Request**: `klt` is the bar period in minutes, `fqt=0` asks for unadjusted prices, `lmt`
//!   is the number of newest bars, and `end=20500101` ends the range in the future, so the newest
//!   bars come back.
//! - **Fields** of a `klines` entry (`fields2=f51..f57`): the bar's **end** (`YYYY-MM-DD HH:MM`,
//!   Shanghai; `09:35` covers 09:30 to 09:35, the opening auction included), open, **close**,
//!   high, low, volume in **lots** of 100 shares (multiplied by 100 here), and the turnover in
//!   CNY (not used).
//! - **Prices** carry the instrument's decimals (two for shares, three for funds);
//!   [`super::normalize`] brings them to the instrument's scale.
//! - **Completion**: during a session the answer ends with the bar in progress, labelled with its
//!   end and holding the volume so far (at 13:52 the last entry is the `13:55` bar). The source
//!   marks nothing as forming; its own clock (the `Date` header) decides ([`super::is_final`]),
//!   exactly as for Sina.
//! - **Depth**: at most [`EASTMONEY_MAX_BARS`] bars (32 trading days, the current one
//!   included), whatever `lmt` asks for.
//! - **Body encoding**: UTF-8 (the security's name is Chinese); read lossily when it is not.

use std::borrow::Cow;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use chrono::{NaiveDateTime, TimeZone};
use chrono_tz::Tz;
use kunlun_common::market::Exchange;
use reqwest::header::{HeaderMap, HeaderValue, DATE, REFERER};
use serde::Deserialize;

use super::sina::{http_date_us, parse_volume, snippet, transport};
use super::{AnomalyKind, BarFetch, CnaBarSource, FetchOutcome, RawBar};
use crate::config::{SourceConfig, SourceKind};

/// Most 5-minute bars the endpoint serves for one symbol: 32 trading days of 48 bars.
pub const EASTMONEY_MAX_BARS: u32 = 1_536;
/// Shares in one lot of the endpoint's volume.
pub const SHARES_PER_LOT: u64 = 100;
/// `rc` of an answer for a code the source does not know.
pub const RC_UNKNOWN: i64 = 100;

/// Market number of a `secid`: 1 for Shanghai, 0 for Shenzhen.
pub const fn market_id(exchange: Exchange) -> u8 {
    match exchange {
        Exchange::Sse => 1,
        Exchange::Szse => 0,
    }
}

/// `secid` of a kunlun symbol on `exchange` (`1.600519`, `0.000001`).
pub fn secid(exchange: Exchange, symbol: &str) -> String {
    format!("{}.{symbol}", market_id(exchange))
}

/// Request URL for the newest `lmt` bars of `secid` with `period_s`-second bars.
pub fn kline_url(base_url: &str, secid: &str, period_s: u32, lmt: u32) -> String {
    format!("{base_url}?secid={secid}&klt={}&fqt=0&lmt={lmt}&end=20500101&fields1=f1,f2,f3&fields2=f51,f52,f53,f54,f55,f56,f57", period_s / 60)
}

/// A bar's end (`2026-11-03 13:05`, local time) as UTC unix microseconds.
pub fn parse_time(t: &str, tz: &Tz) -> Result<i64, String> {
    let local = NaiveDateTime::parse_from_str(t.trim(), "%Y-%m-%d %H:%M").map_err(|e| format!("time {t:?}: {e}"))?;
    tz.from_local_datetime(&local)
        .single()
        .map(|x| x.timestamp_micros())
        .ok_or_else(|| format!("time {t:?} is not a single instant in {tz}"))
}

/// A volume in lots (`"1146"`) as shares (114,600).
pub fn lots_to_shares(s: &str) -> Result<u64, String> {
    parse_volume(s)?
        .checked_mul(SHARES_PER_LOT)
        .ok_or_else(|| format!("volume {s:?} lots does not fit in shares"))
}

/// One `klines` entry as a raw bar: end, open, close, high, low, volume in lots, ...
pub fn parse_kline(line: &str, tz: &Tz) -> Result<RawBar, String> {
    let f: Vec<&str> = line.split(',').collect();
    if f.len() < 6 {
        return Err(format!(
            "kline {:?} has {} fields, expected at least 6",
            snippet(line),
            f.len()
        ));
    }
    Ok(RawBar {
        bar_end_us: parse_time(f[0], tz)?,
        open: f[1].trim().to_string(),
        high: f[3].trim().to_string(),
        low: f[4].trim().to_string(),
        close: f[2].trim().to_string(),
        volume: lots_to_shares(f[5])?,
    })
}

#[derive(Debug, Deserialize)]
struct Answer {
    rc: i64,
    data: Option<Data>,
}

#[derive(Debug, Deserialize)]
struct Data {
    code: Option<String>,
    #[serde(default)]
    klines: Vec<String>,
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
    if http_status != 200 {
        return FetchOutcome::Anomaly {
            kind: AnomalyKind::Status(http_status),
            http_status,
            detail: snippet(&text),
        };
    }
    let body = |detail: String| FetchOutcome::Anomaly {
        kind: AnomalyKind::Body,
        http_status,
        detail,
    };
    let trimmed = text.trim();
    let answer = match serde_json::from_str::<Answer>(trimmed) {
        Ok(a) => a,
        Err(e) => {
            return body(format!("{e}: {}", snippet(trimmed)));
        }
    };
    let Some(data) = answer.data else {
        return if answer.rc == 0 || answer.rc == RC_UNKNOWN {
            FetchOutcome::Unknown { http_status }
        } else {
            body(format!("rc={} without data", answer.rc))
        };
    };
    if let Some(code) = data.code.as_deref().filter(|c| *c != symbol) {
        return body(format!("answer for code {code:?}, asked for {symbol:?}"));
    }
    if data.klines.is_empty() {
        return FetchOutcome::Unknown { http_status };
    }
    match data
        .klines
        .iter()
        .map(|k| parse_kline(k, tz))
        .collect::<Result<Vec<_>, _>>()
    {
        Ok(bars) => FetchOutcome::Bars {
            bars,
            http_status,
            elapsed_ms,
            server_now_us,
        },
        Err(e) => body(e),
    }
}

/// The Eastmoney K-line source over HTTPS.
pub struct EastmoneyKline {
    client: reqwest::Client,
    base_url: String,
    block_statuses: Vec<u16>,
    tz: Tz,
}

impl EastmoneyKline {
    /// A source with the headers and endpoint of `source` (`[markets.cna.source]` and its `eastmoney`
    /// section, whose request timeout bounds the connection), the blocking statuses of its
    /// breaker, and the market's time zone; each request is bounded by its own
    /// [`BarFetch::timeout_ms`]. Makes no request.
    pub fn new(source: &SourceConfig, block_statuses: &[u16], tz: Tz) -> Result<Self, String> {
        let mut headers = HeaderMap::new();
        if !source.eastmoney.referer.is_empty() {
            let v = HeaderValue::from_str(&source.eastmoney.referer)
                .map_err(|e| format!("[markets.cna.source.eastmoney] referer: {e}"))?;
            headers.insert(REFERER, v);
        }
        let timeout = Duration::from_millis(source.timeout_of(SourceKind::Eastmoney).max(1));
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
            base_url: source.eastmoney.base_url.clone(),
            block_statuses: block_statuses.to_vec(),
            tz,
        })
    }
}

#[async_trait]
impl CnaBarSource for EastmoneyKline {
    fn name(&self) -> &'static str {
        "eastmoney"
    }

    fn max_bars(&self) -> Option<u32> {
        Some(EASTMONEY_MAX_BARS)
    }

    async fn fetch(&self, req: &BarFetch) -> FetchOutcome {
        let url = kline_url(
            &self.base_url,
            &secid(req.exchange, &req.symbol),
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
    use crate::config::EastmoneyEndpoint;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    // Answers recorded on 2026-11-03 (request time, `Date` header of the answer), trading
    // afternoon in Shanghai:
    // sh600519_1350      05:50:00Z  Date 05:50:01Z  secid=1.600519&lmt=4: 13:35 ... 13:50
    // sh600519_1352      05:52:25Z  Date 05:52:27Z  secid=1.600519&lmt=3: 13:45, 13:50 and the forming 13:55
    // bj920002           05:52:40Z  Date 05:52:42Z  secid=0.920002&lmt=3 (Beijing under market 0)
    // unknown_699999     05:52:48Z  Date 05:52:48Z  secid=1.699999 (no such instrument): rc=100, data=null
    // sz000001_20261030  05:50:16Z  Date 05:50:18Z  secid=0.000001&lmt=10000 (1523 bars from 2026-09-11 09:35),
    //                                               kept: the 48 bars of 2026-10-30
    // sh600519_20261103  05:53:01Z  Date 05:53:02Z  secid=1.600519&lmt=10000 (1523 bars), kept: the 35 bars
    //                                               of 2026-11-03 up to the forming 13:55
    const AT_1350: &str = include_str!("../../../../tests/fixtures/eastmoney/sh600519_1350.json");
    const AT_1352: &str = include_str!("../../../../tests/fixtures/eastmoney/sh600519_1352.json");
    const BJ: &str = include_str!("../../../../tests/fixtures/eastmoney/bj920002.json");
    const UNKNOWN: &str = include_str!("../../../../tests/fixtures/eastmoney/unknown_699999.json");
    const SZ_DAY: &str = include_str!("../../../../tests/fixtures/eastmoney/sz000001_20261030.json");
    const SH_TODAY: &str = include_str!("../../../../tests/fixtures/eastmoney/sh600519_20261103.json");
    /// Sina's answer for the same Shenzhen day (volume in shares).
    const SINA_SZ_50: &str = include_str!("../../../../tests/fixtures/sina/sz000001_50.json");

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
    fn codes_follow_the_exchange() {
        assert_eq!(secid(Exchange::Sse, "600519"), "1.600519");
        assert_eq!(secid(Exchange::Szse, "000001"), "0.000001");
        assert_eq!(
            secid(Exchange::Sse, "000001"),
            "1.000001",
            "the same digits on another exchange are another instrument"
        );
        assert_eq!((market_id(Exchange::Sse), market_id(Exchange::Szse)), (1, 0));
        assert_eq!(
            kline_url("https://example.invalid/kline", "1.600519", 300, 3),
            "https://example.invalid/kline?secid=1.600519&klt=5&fqt=0&lmt=3&end=20500101&fields1=f1,f2,f3&fields2=f51,f52,f53,f54,f55,f56,f57"
        );
    }

    #[test]
    fn times_and_lots() {
        assert_eq!(parse_time("2026-11-03 13:05", &tz()), Ok(sh(2026, 11, 3, 13, 5, 0)));
        assert_eq!(
            parse_time("2026-10-30 15:00", &tz()),
            Ok(1_793_343_600_000_000),
            "15:00 Shanghai is 07:00 UTC"
        );
        for bad in ["2026-11-03 13:05:00", "13:05", "2026-11-03"] {
            assert!(parse_time(bad, &tz()).is_err(), "{bad}");
        }
        assert_eq!(lots_to_shares("1146"), Ok(114_600));
        assert_eq!(lots_to_shares("0"), Ok(0));
        assert_eq!(lots_to_shares("1146.000"), Ok(114_600));
        for bad in ["", "12.5", "-3", "1e3", "184467440737095517"] {
            assert!(lots_to_shares(bad).is_err(), "{bad}");
        }
    }

    /// Recorded answers and the ways an answer can go wrong, one row each.
    #[test]
    fn classifies_answers() {
        let bars = bars_of(c(200, AT_1350, "600519"));
        assert_eq!(bars.len(), 4);
        assert_eq!(
            bars[0],
            RawBar {
                bar_end_us: sh(2026, 11, 3, 13, 35, 0),
                open: "1468.02".into(),
                high: "1471.31".into(),
                low: "1466.60".into(),
                close: "1470.77".into(),
                volume: 117_600,
            }
        );
        assert_eq!(bars[3].bar_end_us, sh(2026, 11, 3, 13, 50, 0));
        assert!(
            bars.windows(2).all(|w| w[0].bar_end_us < w[1].bar_end_us),
            "oldest first"
        );
        assert_eq!(
            bars_of(c(200, BJ, "920002")).len(),
            3,
            "Beijing is served under market 0"
        );
        let table: [(u16, &str, FetchOutcome); 7] = [
            (200, UNKNOWN, FetchOutcome::Unknown { http_status: 200 }),
            (
                200,
                r#"{"rc":0,"data":null}"#,
                FetchOutcome::Unknown { http_status: 200 },
            ),
            (
                200,
                r#"{"rc":0,"data":{"code":"600519","market":1,"klines":[]}}"#,
                FetchOutcome::Unknown { http_status: 200 },
            ),
            (
                403,
                "Forbidden",
                FetchOutcome::Anomaly {
                    kind: AnomalyKind::Blocked(403),
                    http_status: 403,
                    detail: "Forbidden".into(),
                },
            ),
            (
                429,
                "",
                FetchOutcome::Anomaly {
                    kind: AnomalyKind::Blocked(429),
                    http_status: 429,
                    detail: String::new(),
                },
            ),
            (
                456,
                "",
                FetchOutcome::Anomaly {
                    kind: AnomalyKind::Blocked(456),
                    http_status: 456,
                    detail: String::new(),
                },
            ),
            (
                503,
                "busy",
                FetchOutcome::Anomaly {
                    kind: AnomalyKind::Status(503),
                    http_status: 503,
                    detail: "busy".into(),
                },
            ),
        ];
        for (status, body, want) in table {
            assert_eq!(c(status, body, "600519"), want, "{status} {body}");
        }
        for body in [
            "<html>The resource cannot be found.</html>",
            "{}",
            r#"{"rc":102,"data":null}"#,
            r#"{"rc":0,"data":{"code":"000001","klines":["2026-11-03 13:05,1,1,1,1,1,1"]}}"#,
            r#"{"rc":0,"data":{"code":"600519","klines":["2026-11-03 13:05,1454.00,1457.48,1457.48"]}}"#,
            r#"{"rc":0,"data":{"code":"600519","klines":["soon,1454.00,1457.48,1457.48,1452.01,1146,1.00"]}}"#,
            r#"{"rc":0,"data":{"code":"600519","klines":["2026-11-03 13:05,1454.00,1457.48,1457.48,1452.01,11.5,1.00"]}}"#,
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
        // A body that is not UTF-8 is read lossily and judged like any other.
        assert!(matches!(
            classify(200, &[0xC4, 0xE3], "600519", &BLOCK, &tz(), 0, None),
            FetchOutcome::Anomaly {
                kind: AnomalyKind::Body,
                ..
            }
        ));
    }

    /// The bars the reason for this source rests on (600519 on 2026-11-03): the first bar after the
    /// midday break opens at its own first trade, not at the 11:30 price, and lows are the
    /// exchange's; the opening auction is part of the 09:35 bar.
    #[test]
    fn bars_are_the_exchanges() {
        let r = rules();
        let server_now = http_date_us("Tue, 03 Nov 2026 05:53:02 GMT").unwrap();
        let day: Vec<_> = bars_of(c(200, SH_TODAY, "600519"))
            .iter()
            .map(|b| normalize(b, &r, server_now).unwrap())
            .collect();
        assert_eq!(day.len(), 35, "09:35 ... 11:30 and 13:05 ... 13:55");
        let at = |h, m| {
            day.iter()
                .find(|n| n.bar.bar_end_us == sh(2026, 11, 3, h, m, 0))
                .unwrap()
        };
        let ohlc = |h, m| {
            let b = &at(h, m).bar;
            (b.open.clone(), b.high.clone(), b.low.clone(), b.close.clone())
        };
        let s = |a: &str, b: &str, c: &str, d: &str| (a.to_string(), b.to_string(), c.to_string(), d.to_string());
        assert_eq!(ohlc(13, 5), s("1454.00", "1457.48", "1452.01", "1457.48"));
        assert_eq!(ohlc(9, 35), s("1450.00", "1450.00", "1435.10", "1437.32"));
        assert_eq!(at(13, 15).bar.low, "1458.63");
        assert_eq!(at(13, 5).bar.volume, 114_600);
        assert!(day.iter().all(|n| n.trading_day == 20261103 && !n.scale_mismatch));
        assert!(!at(13, 55).bar.is_final, "the bar in progress");
        assert!(at(13, 50).bar.is_final);
    }

    /// The volume unit is the lot: the 48 bars of 2026-10-30 add up to the day's volume in shares
    /// within the rounding to whole lots (Sina's bars of the same day, in shares: 186,424,507).
    #[test]
    fn volume_is_in_lots() {
        let r = rules();
        let server_now = http_date_us("Tue, 03 Nov 2026 05:50:18 GMT").unwrap();
        let day: Vec<_> = bars_of(c(200, SZ_DAY, "000001"))
            .iter()
            .map(|b| normalize(b, &r, server_now).unwrap())
            .collect();
        assert_eq!(day.len(), 48);
        assert!(day
            .iter()
            .all(|n| n.trading_day == 20261030 && n.bar.is_final && n.bar.volume % 100 == 0));
        let shares: u64 = day.iter().map(|n| n.bar.volume).sum();
        assert_eq!(shares, 186_476_700);
        let sina: u64 = bars_of(super::super::sina::classify(
            200,
            SINA_SZ_50.as_bytes(),
            &BLOCK,
            &tz(),
            0,
            None,
        ))
        .iter()
        .filter(|b| b.bar_end_us > sh(2026, 10, 30, 0, 0, 0))
        .map(|b| b.volume)
        .sum();
        assert_eq!(sina, 186_424_507);
        assert!(shares.abs_diff(sina) * 1_000 < sina, "within 0.1 %");
    }

    /// Completion by the source's clock: the answer at 13:52:27 ends with the forming 13:55 bar;
    /// the answer at 13:50:01 already holds the whole 13:50 bar, still forming until 13:50:30.
    #[test]
    fn completion_by_the_date_header() {
        let r = rules();
        let at_1352 = http_date_us("Tue, 03 Nov 2026 05:52:27 GMT").unwrap();
        let b = bars_of(classify(
            200,
            AT_1352.as_bytes(),
            "600519",
            &BLOCK,
            &tz(),
            0,
            Some(at_1352),
        ));
        let n: Vec<_> = b.iter().map(|x| normalize(x, &r, at_1352).unwrap()).collect();
        assert_eq!(
            n.iter()
                .map(|x| (x.bar.bar_end_us, x.bar.is_final, x.bar.volume))
                .collect::<Vec<_>>(),
            vec![
                (sh(2026, 11, 3, 13, 45, 0), true, 143_600),
                (sh(2026, 11, 3, 13, 50, 0), true, 145_500),
                (sh(2026, 11, 3, 13, 55, 0), false, 28_100)
            ]
        );
        let at_1350 = http_date_us("Tue, 03 Nov 2026 05:50:01 GMT").unwrap();
        let b = bars_of(classify(
            200,
            AT_1350.as_bytes(),
            "600519",
            &BLOCK,
            &tz(),
            0,
            Some(at_1350),
        ));
        assert_eq!(b[3].bar_end_us, sh(2026, 11, 3, 13, 50, 0));
        assert!(!normalize(&b[3], &r, at_1350).unwrap().bar.is_final);
        assert!(normalize(&b[3], &r, sh(2026, 11, 3, 13, 50, 30)).unwrap().bar.is_final);
        assert_eq!(
            normalize(&b[3], &r, at_1352).unwrap().bar,
            n[1].bar,
            "the complete 13:50 bar is the same in both answers"
        );
    }

    #[tokio::test]
    async fn fetches_over_http_from_a_local_stub() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut req = vec![0u8; 4096];
            let n = sock.read(&mut req).await.unwrap();
            let head = format!(
                "HTTP/1.1 200 OK\r\nServer: Microsoft-IIS/10.0\r\nDate: Tue, 03 Nov 2026 05:52:27 GMT\r\nContent-Type: application/json; charset=UTF-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                AT_1352.len()
            );
            sock.write_all(head.as_bytes()).await.unwrap();
            sock.write_all(AT_1352.as_bytes()).await.unwrap();
            String::from_utf8_lossy(&req[..n]).to_string()
        });
        let source = SourceConfig {
            eastmoney: EastmoneyEndpoint {
                base_url: format!("http://{addr}/api/qt/stock/kline/get"),
                referer: "https://example.invalid/".into(),
                ..EastmoneyEndpoint::default()
            },
            request_timeout_ms: 5_000,
            ..SourceConfig::default()
        };
        let em = EastmoneyKline::new(&source, &BLOCK, tz()).unwrap();
        assert_eq!((em.name(), em.max_bars()), ("eastmoney", Some(EASTMONEY_MAX_BARS)));
        let req = BarFetch {
            symbol: "600519".into(),
            exchange: Exchange::Sse,
            period_s: 300,
            datalen: 3,
            timeout_ms: 5_000,
        };
        match em.fetch(&req).await {
            FetchOutcome::Bars {
                bars,
                http_status: 200,
                server_now_us,
                ..
            } => {
                assert_eq!(bars.len(), 3);
                assert_eq!(server_now_us, Some(sh(2026, 11, 3, 13, 52, 27)));
            }
            other => panic!("{other:?}"),
        }
        let request = server.await.unwrap();
        assert!(
            request.starts_with(
                "GET /api/qt/stock/kline/get?secid=1.600519&klt=5&fqt=0&lmt=3&end=20500101&fields1=f1,f2,f3&fields2=f51,f52,f53,f54,f55,f56,f57 HTTP/1.1"
            ),
            "{request}"
        );
        let lower = request.to_ascii_lowercase();
        assert!(lower.contains("referer: https://example.invalid/"), "{request}");
        assert!(
            lower.contains(&format!("user-agent: kunlun-quote/{}", env!("CARGO_PKG_VERSION"))),
            "the default user agent names the service: {request}"
        );
        assert!(lower.contains("accept-encoding: gzip"), "{request}");
        // Nothing listens on the port any more: a connection anomaly.
        match em.fetch(&req).await {
            FetchOutcome::Anomaly {
                kind, http_status: 0, ..
            } => assert!(matches!(kind, AnomalyKind::Connect | AnomalyKind::Timeout), "{kind:?}"),
            other => panic!("expected an anomaly, got {other:?}"),
        }
    }
}
