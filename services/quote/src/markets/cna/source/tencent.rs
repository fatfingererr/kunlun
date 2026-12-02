//! [`TencentKline`]: A-share 5-minute bars from Tencent's K-line endpoint, one symbol per
//! request. Its bars match the exchange's own 5-minute bars (as Eastmoney's do), unlike those of
//! [`super::sina`], which are built from periodic snapshots.
//!
//! ```text
//! GET {base_url}?param=sh600519,m5,,3
//! User-Agent: <[markets.cna.source] user_agent>
//!
//! 200, content-type: text/html; charset=UTF-8
//! {"code":0,"msg":"","data":{"sh600519":{"qt":{"sh600519":["1","...","600519",...],...},
//!  "m5":[["202611161450","1449.92","1454.79","1454.79","1449.28","2089.00",{},"1.67"], ...],"prec":"1435.26"}}}
//! ```
//!
//! | Answer | Outcome |
//! |---|---|
//! | 200, `code` 0, `data.<code>.m5` holding bars, oldest first | [`FetchOutcome::Bars`] |
//! | 200, `code` 0, `m5` empty and `qt.<code>` empty or absent: the source does not know the symbol | [`FetchOutcome::Unknown`] |
//! | 200, `code` 0, `m5` empty and `qt.<code>` holding the quote: a known symbol without bars | [`FetchOutcome::Empty`] |
//! | A status of the breaker's `block_statuses` (403, 429, 456) | [`AnomalyKind::Blocked`] |
//! | Any other status; `code` other than 0; a body that is not the expected JSON, has no entry for the code asked for, or holds a row that does not parse; a timeout; a connection failure | the matching [`AnomalyKind`] |
//!
//! - **Codes**: `sh` and the six digits for Shanghai (main board and STAR), `sz` for Shenzhen
//!   (main board and ChiNext), from the instrument's exchange, never from the digits (the codes
//!   of [`super::sina::sina_code`]).
//! - **Request**: `param={code},m{minutes},,{n}` asks for the newest `n` bars of one symbol (a
//!   second `param` is ignored). The endpoint serves at most [`TENCENT_MAX_BARS`] bars and answers
//!   a larger `n` with only 320, so a request never asks for more ([`kline_url`]).
//! - **Rows** of `m5`: the bar's **end** (`YYYYMMDDHHMM`, Shanghai), open, **close**, high, low,
//!   volume, an object, and the turnover in percent (not used). Bars end 09:35 ... 11:30 and
//!   13:05 ... 15:00; the 09:35 bar holds the opening auction.
//! - **Volume** is a decimal string (`"177004.40"`): in lots of 100 shares for the main boards,
//!   ChiNext and funds, in shares for STAR (688xxx, 689xxx) ([`volume_unit`]); it is scaled to
//!   shares and rounded to whole shares ([`volume_shares`]).
//! - **Prices** carry the instrument's decimals (two for shares, three for funds);
//!   [`super::normalize`] brings them to the instrument's scale.
//! - **Completion**: during a session the answer ends with the bar in progress, labelled with its
//!   end. The source marks nothing as forming; its own clock (the `Date` header) decides
//!   ([`super::is_final`]), as for the other sources.
//! - **Body encoding**: UTF-8 (names are escaped); read lossily when it is not.
//!
//! The adapter needs nothing of the running service: a command can build it from the
//! configuration ([`TencentKline::new`]) and pass its bars through [`super::normalize`].

use std::borrow::Cow;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use chrono::{NaiveDateTime, TimeZone};
use chrono_tz::Tz;
use kunlun_common::market::Exchange;
use reqwest::header::{HeaderMap, HeaderValue, DATE, REFERER};
use serde_json::Value;

use super::eastmoney::SHARES_PER_LOT;
use super::sina::{http_date_us, sina_code, snippet, transport};
use super::{AnomalyKind, BarFetch, CnaBarSource, FetchOutcome, RawBar};
use crate::config::{SourceConfig, SourceKind};

/// Most 5-minute bars the endpoint serves for one symbol (about 16.7 trading days); a larger
/// request is answered with 320 bars.
pub const TENCENT_MAX_BARS: u32 = 800;
/// Most decimals of a volume string.
const MAX_VOLUME_DECIMALS: usize = 6;

/// Request URL for the newest `n` bars of `code` with `period_s`-second bars; `n` is kept within
/// 1 ..= [`TENCENT_MAX_BARS`].
pub fn kline_url(base_url: &str, code: &str, period_s: u32, n: u32) -> String {
    format!(
        "{base_url}?param={code},m{},,{}",
        period_s / 60,
        n.clamp(1, TENCENT_MAX_BARS)
    )
}

/// Shares per unit of the endpoint's volume for `symbol` on `exchange`: 1 for STAR (688xxx,
/// 689xxx), else a lot of [`SHARES_PER_LOT`].
pub fn volume_unit(exchange: Exchange, symbol: &str) -> u64 {
    let star = exchange == Exchange::Sse && (symbol.starts_with("688") || symbol.starts_with("689"));
    if star {
        1
    } else {
        SHARES_PER_LOT
    }
}

/// A bar's end (`202611161500`, local time) as UTC unix microseconds.
pub fn parse_time(t: &str, tz: &Tz) -> Result<i64, String> {
    let t = t.trim();
    if t.len() != 12 || !t.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("time {t:?} is not YYYYMMDDHHMM"));
    }
    let local = NaiveDateTime::parse_from_str(t, "%Y%m%d%H%M").map_err(|e| format!("time {t:?}: {e}"))?;
    tz.from_local_datetime(&local)
        .single()
        .map(|x| x.timestamp_micros())
        .ok_or_else(|| format!("time {t:?} is not a single instant in {tz}"))
}

/// A volume string (`"16737.20"`) in units of `unit` shares, as whole shares rounded half up
/// (1,673,720 for lots of 100).
pub fn volume_shares(s: &str, unit: u64) -> Result<u64, String> {
    let t = s.trim();
    let (whole, frac) = t.split_once('.').unwrap_or((t, ""));
    if whole.is_empty()
        || !whole.bytes().all(|b| b.is_ascii_digit())
        || !frac.bytes().all(|b| b.is_ascii_digit())
        || frac.len() > MAX_VOLUME_DECIMALS
    {
        return Err(format!("volume {s:?} is not a decimal"));
    }
    let digits: u128 = format!("{whole}{frac}")
        .parse()
        .map_err(|e| format!("volume {s:?}: {e}"))?;
    let scale = 10u128.pow(u32::try_from(frac.len()).unwrap_or(0));
    let scaled = digits
        .checked_mul(u128::from(unit))
        .ok_or_else(|| format!("volume {s:?} does not fit in shares"))?;
    u64::try_from((scaled + scale / 2) / scale).map_err(|_| format!("volume {s:?} does not fit in shares"))
}

/// One row (`[end, open, close, high, low, volume, {}, turnover]`) as a raw bar; volume in units of
/// `unit` shares.
pub fn parse_row(row: &Value, tz: &Tz, unit: u64) -> Result<RawBar, String> {
    let shown = || snippet(&row.to_string());
    let cells = row.as_array().ok_or_else(|| format!("row {} is not a list", shown()))?;
    let text = |i: usize| -> Result<&str, String> {
        cells
            .get(i)
            .and_then(Value::as_str)
            .map(str::trim)
            .ok_or_else(|| format!("row {} has no text in field {i}", shown()))
    };
    Ok(RawBar {
        bar_end_us: parse_time(text(0)?, tz)?,
        open: text(1)?.to_string(),
        high: text(3)?.to_string(),
        low: text(4)?.to_string(),
        close: text(2)?.to_string(),
        volume: volume_shares(text(5)?, unit)?,
    })
}

/// Classify one answer to a request for `code` (`sh600519`) with `period_s`-second bars whose
/// volume counts units of `unit` shares (see the module documentation).
#[allow(clippy::too_many_arguments)]
pub fn classify(
    http_status: u16,
    body: &[u8],
    code: &str,
    period_s: u32,
    unit: u64,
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
    match answer.get("code").and_then(Value::as_i64) {
        Some(0) => {}
        other => {
            let msg = answer.get("msg").and_then(Value::as_str).unwrap_or_default();
            return bad(format!(
                "code={} msg={msg:?}",
                other.map_or_else(|| "-".to_string(), |c| c.to_string())
            ));
        }
    }
    let Some(data) = answer.get("data").and_then(Value::as_object) else {
        return bad(format!("no data object: {}", snippet(trimmed)));
    };
    let Some(entry) = data.get(code) else {
        let other: Vec<&str> = data.keys().map(String::as_str).collect();
        return bad(format!("no entry for {code:?} (entries: {other:?})"));
    };
    let key = format!("m{}", period_s / 60);
    let Some(rows) = entry.get(&key).and_then(Value::as_array) else {
        return bad(format!("entry for {code:?} has no {key} list"));
    };
    if rows.is_empty() {
        let quote = entry.get("qt").and_then(|q| q.get(code));
        let known = quote.is_some_and(|q| q.as_array().is_none_or(|a| !a.is_empty()));
        return if known {
            FetchOutcome::Empty { http_status }
        } else {
            FetchOutcome::Unknown { http_status }
        };
    }
    match rows
        .iter()
        .map(|r| parse_row(r, tz, unit))
        .collect::<Result<Vec<_>, _>>()
    {
        Ok(bars) => FetchOutcome::Bars {
            bars,
            http_status,
            elapsed_ms,
            server_now_us,
        },
        Err(e) => bad(e),
    }
}

/// The Tencent K-line source over HTTPS.
pub struct TencentKline {
    client: reqwest::Client,
    base_url: String,
    block_statuses: Vec<u16>,
    tz: Tz,
}

impl TencentKline {
    /// A source with the user agent and endpoint of `source` (`[markets.cna.source]` and its
    /// `tencent` section, whose request timeout bounds the connection), the blocking statuses of
    /// its breaker, and the market's time zone; each request is bounded by its own
    /// [`BarFetch::timeout_ms`]. Makes no request.
    pub fn new(source: &SourceConfig, block_statuses: &[u16], tz: Tz) -> Result<Self, String> {
        let mut headers = HeaderMap::new();
        if !source.tencent.referer.is_empty() {
            let v = HeaderValue::from_str(&source.tencent.referer)
                .map_err(|e| format!("[markets.cna.source.tencent] referer: {e}"))?;
            headers.insert(REFERER, v);
        }
        let timeout = Duration::from_millis(source.timeout_of(SourceKind::Tencent).max(1));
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
            base_url: source.tencent.base_url.clone(),
            block_statuses: block_statuses.to_vec(),
            tz,
        })
    }
}

#[async_trait]
impl CnaBarSource for TencentKline {
    fn name(&self) -> &'static str {
        "tencent"
    }

    fn max_bars(&self) -> Option<u32> {
        Some(TENCENT_MAX_BARS)
    }

    async fn fetch(&self, req: &BarFetch) -> FetchOutcome {
        let code = sina_code(req.exchange, &req.symbol);
        let url = kline_url(&self.base_url, &code, req.period_s, req.datalen);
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
            &code,
            req.period_s,
            volume_unit(req.exchange, &req.symbol),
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
    use crate::config::{TencentEndpoint, DEFAULT_HISTORY_BARS};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    // Answers recorded on 2026-11-16 after the close (`Date: Mon, 16 Nov 2026 07:16:28 GMT`):
    // sh600519_3        param=sh600519,m5,,3: 14:50, 14:55, 15:00 (lots)
    // sh688981_2        param=sh688981,m5,,2: STAR, volume in shares
    // sz000001_2        param=sz000001,m5,,2: lots
    // sh510300_2        param=sh510300,m5,,2: an ETF, three decimals, lots
    // sz159915_2        param=sz159915,m5,,2: an ETF, lots
    // sz300750_2        param=sz300750,m5,,2: ChiNext, lots
    // unknown_sh699999  param=sh699999,m5,,3 (no such instrument): empty m5 and an empty quote
    const SH_3: &str = include_str!("../../../../tests/fixtures/tencent/sh600519_3.json");
    const STAR: &str = include_str!("../../../../tests/fixtures/tencent/sh688981_2.json");
    const SZ: &str = include_str!("../../../../tests/fixtures/tencent/sz000001_2.json");
    const ETF_SH: &str = include_str!("../../../../tests/fixtures/tencent/sh510300_2.json");
    const ETF_SZ: &str = include_str!("../../../../tests/fixtures/tencent/sz159915_2.json");
    const CHINEXT: &str = include_str!("../../../../tests/fixtures/tencent/sz300750_2.json");
    const UNKNOWN: &str = include_str!("../../../../tests/fixtures/tencent/unknown_sh699999.json");
    /// The `Date` header of the recorded answers.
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

    /// The answer `body` to a request for `symbol` on `exchange`.
    fn c(status: u16, body: &str, exchange: Exchange, symbol: &str) -> FetchOutcome {
        classify(
            status,
            body.as_bytes(),
            &sina_code(exchange, symbol),
            300,
            volume_unit(exchange, symbol),
            &BLOCK,
            &tz(),
            7,
            None,
        )
    }

    fn row(time: &str, volume: &str) -> String {
        format!(
            r#"{{"code":0,"msg":"","data":{{"sh600519":{{"qt":{{"sh600519":["1"]}},"m5":[["{time}","10.00","10.05","10.10","9.95","{volume}",{{}},"0.10"]]}}}}}}"#
        )
    }

    #[test]
    fn codes_urls_and_units() {
        assert_eq!(sina_code(Exchange::Sse, "688981"), "sh688981", "STAR is under sh");
        assert_eq!(sina_code(Exchange::Szse, "300750"), "sz300750", "ChiNext is under sz");
        assert_eq!(
            kline_url("https://example.invalid/kline", "sh600519", 300, 3),
            "https://example.invalid/kline?param=sh600519,m5,,3"
        );
        assert_eq!(
            TENCENT_MAX_BARS, DEFAULT_HISTORY_BARS,
            "the default history is the depth of this endpoint"
        );
        assert_eq!(
            kline_url("http://x/k", "sz000001", 300, 2_000),
            "http://x/k?param=sz000001,m5,,800",
            "never more than the endpoint serves"
        );
        assert_eq!(
            kline_url("http://x/k", "sz000001", 300, 0),
            "http://x/k?param=sz000001,m5,,1"
        );
        let units: Vec<u64> = [
            (Exchange::Sse, "600519"),
            (Exchange::Sse, "688981"),
            (Exchange::Sse, "689009"),
            (Exchange::Sse, "510300"),
            (Exchange::Szse, "000001"),
            (Exchange::Szse, "300750"),
            (Exchange::Szse, "159915"),
            (Exchange::Szse, "688981"),
        ]
        .iter()
        .map(|(e, s)| volume_unit(*e, s))
        .collect();
        assert_eq!(units, [100, 1, 1, 100, 100, 100, 100, 100]);
    }

    #[test]
    fn times_and_decimal_volumes() {
        assert_eq!(parse_time("202611161500", &tz()), Ok(sh(2026, 11, 16, 15, 0, 0)));
        assert_eq!(parse_time("202611160935", &tz()), Ok(sh(2026, 11, 16, 9, 35, 0)));
        for bad in [
            "2026111615",
            "20261116150000",
            "2026-11-16 15:00",
            "202613161500",
            "20261116150x",
        ] {
            assert!(parse_time(bad, &tz()).is_err(), "{bad}");
        }
        assert_eq!(volume_shares("1756.00", 100), Ok(175_600));
        assert_eq!(volume_shares("16737.20", 100), Ok(1_673_720));
        assert_eq!(volume_shares("177004.40", 100), Ok(17_700_440));
        assert_eq!(volume_shares("6952660.000", 100), Ok(695_266_000));
        assert_eq!(volume_shares("1865107.00", 1), Ok(1_865_107));
        assert_eq!(volume_shares("123.456", 100), Ok(12_346), "rounded to whole shares");
        assert_eq!(volume_shares("2.5", 1), Ok(3), "half up");
        assert_eq!(volume_shares("2.49", 1), Ok(2));
        assert_eq!(volume_shares("0", 100), Ok(0));
        assert_eq!(volume_shares(" 42 ", 100), Ok(4_200));
        for bad in [
            "",
            ".5",
            "-3",
            "1e3",
            "12,5",
            "1.2345678",
            "abc",
            "99999999999999999999",
        ] {
            assert!(volume_shares(bad, 100).is_err(), "{bad}");
        }
    }

    /// Recorded answers: Shanghai and Shenzhen, lots and STAR shares, funds with three decimals.
    #[test]
    fn classifies_recorded_answers() {
        let bars = bars_of(c(200, SH_3, Exchange::Sse, "600519"));
        assert_eq!(bars.len(), 3);
        assert_eq!(
            bars[0],
            RawBar {
                bar_end_us: sh(2026, 11, 16, 14, 50, 0),
                open: "1449.92".into(),
                high: "1454.79".into(),
                low: "1449.28".into(),
                close: "1454.79".into(),
                volume: 208_900,
            }
        );
        assert_eq!(
            (bars[2].bar_end_us, bars[2].close.as_str(), bars[2].high.as_str()),
            (sh(2026, 11, 16, 15, 0, 0), "1453.90", "1454.79"),
            "close comes before high"
        );
        assert!(
            bars.windows(2).all(|w| w[0].bar_end_us < w[1].bar_end_us),
            "oldest first"
        );
        let star = bars_of(c(200, STAR, Exchange::Sse, "688981"));
        assert_eq!(
            star.iter().map(|b| b.volume).collect::<Vec<_>>(),
            [1_865_107, 1_251_953],
            "STAR counts shares"
        );
        let sz = bars_of(c(200, SZ, Exchange::Szse, "000001"));
        assert_eq!(
            sz.iter().map(|b| b.volume).collect::<Vec<_>>(),
            [5_875_600, 4_289_600],
            "lots of 100"
        );
        let etf = bars_of(c(200, ETF_SH, Exchange::Sse, "510300"));
        assert_eq!((etf[0].open.as_str(), etf[0].volume), ("4.049", 695_266_000));
        assert_eq!(bars_of(c(200, ETF_SZ, Exchange::Szse, "159915"))[1].volume, 112_454_700);
        let gem = bars_of(c(200, CHINEXT, Exchange::Szse, "300750"));
        assert_eq!((gem[1].close.as_str(), gem[1].volume), ("240.50", 898_500));
        // The decimals of a volume survive the lots.
        assert_eq!(
            bars_of(c(200, &row("202611161500", "16737.20"), Exchange::Sse, "600519"))[0].volume,
            1_673_720
        );
    }

    /// An unknown code, a known one without bars, and the ways an answer can go wrong.
    #[test]
    fn classifies_unknown_empty_and_anomalies() {
        assert_eq!(
            c(200, UNKNOWN, Exchange::Sse, "699999"),
            FetchOutcome::Unknown { http_status: 200 }
        );
        let known_empty = r#"{"code":0,"msg":"","data":{"sh600519":{"qt":{"sh600519":["1","name","600519"]},"m5":[],"prec":"1.00"}}}"#;
        assert_eq!(
            c(200, known_empty, Exchange::Sse, "600519"),
            FetchOutcome::Empty { http_status: 200 }
        );
        let no_quote = r#"{"code":0,"msg":"","data":{"sh600519":{"m5":[]}}}"#;
        assert_eq!(
            c(200, no_quote, Exchange::Sse, "600519"),
            FetchOutcome::Unknown { http_status: 200 }
        );
        for (status, kind) in [
            (403, AnomalyKind::Blocked(403)),
            (429, AnomalyKind::Blocked(429)),
            (456, AnomalyKind::Blocked(456)),
            (502, AnomalyKind::Status(502)),
        ] {
            match c(status, "Bad Gateway", Exchange::Sse, "600519") {
                FetchOutcome::Anomaly {
                    kind: k,
                    http_status,
                    detail,
                } => assert_eq!((k, http_status, detail.as_str()), (kind, status, "Bad Gateway")),
                other => panic!("{status}: {other:?}"),
            }
        }
        for body in [
            "<html>502 Bad Gateway</html>",
            "",
            "[]",
            r#"{"code":-1,"msg":"param error","data":{}}"#,
            r#"{"code":"0","msg":"","data":{}}"#,
            r#"{"msg":""}"#,
            r#"{"code":0,"msg":"","data":[]}"#,
            r#"{"code":0,"msg":"","data":{}}"#,
            r#"{"code":0,"msg":"","data":{"sz000001":{"qt":{},"m5":[]}}}"#,
            r#"{"code":0,"msg":"","data":{"sh600519":{"qt":{},"day":[]}}}"#,
            r#"{"code":0,"msg":"","data":{"sh600519":{"m5":[["202611161500","10.00","10.05","10.10"]]}}}"#,
            r#"{"code":0,"msg":"","data":{"sh600519":{"m5":["202611161500"]}}}"#,
            r#"{"code":0,"msg":"","data":{"sh600519":{"m5":[["2026-11-16 15:00","10.00","10.05","10.10","9.95","1.00",{},"0.1"]]}}}"#,
            r#"{"code":0,"msg":"","data":{"sh600519":{"m5":[["202611161500","10.00","10.05","10.10","9.95",1756,{},"0.1"]]}}}"#,
        ] {
            assert!(
                matches!(
                    c(200, body, Exchange::Sse, "600519"),
                    FetchOutcome::Anomaly {
                        kind: AnomalyKind::Body,
                        http_status: 200,
                        ..
                    }
                ),
                "{body}"
            );
        }
        assert!(matches!(
            c(200, &row("202611161500", "-5"), Exchange::Sse, "600519"),
            FetchOutcome::Anomaly {
                kind: AnomalyKind::Body,
                ..
            }
        ));
        // A body that is not UTF-8 is read lossily and judged like any other.
        assert!(matches!(
            classify(200, &[0xC4, 0xE3], "sh600519", 300, 100, &BLOCK, &tz(), 0, None),
            FetchOutcome::Anomaly {
                kind: AnomalyKind::Body,
                ..
            }
        ));
    }

    /// Completion by the source's clock: at 14:58 the 15:00 bar is still forming and the 14:55 bar
    /// is complete; after the close every bar is complete, with the instrument's scale.
    #[test]
    fn completion_by_the_date_header() {
        let r = rules();
        let bars = bars_of(classify(
            200,
            SH_3.as_bytes(),
            "sh600519",
            300,
            100,
            &BLOCK,
            &tz(),
            0,
            None,
        ));
        let at_1458 = sh(2026, 11, 16, 14, 58, 0);
        let n: Vec<_> = bars.iter().map(|b| normalize(b, &r, at_1458).unwrap()).collect();
        assert_eq!(
            n.iter().map(|x| x.bar.is_final).collect::<Vec<_>>(),
            [true, true, false],
            "the newest bar is forming"
        );
        assert!(
            !normalize(&bars[1], &r, sh(2026, 11, 16, 14, 55, 29))
                .unwrap()
                .bar
                .is_final,
            "complete 30 s after its end"
        );
        let after = http_date_us(DATE_1516).unwrap();
        let day: Vec<_> = bars.iter().map(|b| normalize(b, &r, after).unwrap()).collect();
        assert!(day
            .iter()
            .all(|x| x.bar.is_final && x.trading_day == 20261116 && !x.scale_mismatch));
        assert_eq!(
            (
                day[2].bar.open.as_str(),
                day[2].bar.high.as_str(),
                day[2].bar.low.as_str(),
                day[2].bar.close.as_str(),
                day[2].bar.volume
            ),
            ("1453.00", "1454.79", "1452.07", "1453.90", 175_600)
        );
        // A fund's third decimal is kept and flagged at the default share scale.
        let etf = bars_of(c(200, ETF_SH, Exchange::Sse, "510300"));
        assert!(normalize(&etf[0], &r, after).unwrap().scale_mismatch);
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
                "HTTP/1.1 200 OK\r\nDate: {DATE_1516}\r\nContent-Type: text/html; charset=UTF-8\r\nServer: TAPISIX/3.3.2\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                STAR.len()
            );
            sock.write_all(head.as_bytes()).await.unwrap();
            sock.write_all(STAR.as_bytes()).await.unwrap();
            String::from_utf8_lossy(&req[..n]).to_string()
        });
        let source = SourceConfig {
            tencent: TencentEndpoint {
                base_url: format!("http://{addr}/appstock/app/kline/mkline"),
                ..TencentEndpoint::default()
            },
            request_timeout_ms: 5_000,
            ..SourceConfig::default()
        };
        let tx = TencentKline::new(&source, &BLOCK, tz()).unwrap();
        assert_eq!((tx.name(), tx.max_bars()), ("tencent", Some(TENCENT_MAX_BARS)));
        let req = BarFetch {
            symbol: "688981".into(),
            exchange: Exchange::Sse,
            period_s: 300,
            datalen: 2,
            timeout_ms: 5_000,
        };
        match tx.fetch(&req).await {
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
            request.starts_with("GET /appstock/app/kline/mkline?param=sh688981,m5,,2 HTTP/1.1"),
            "{request}"
        );
        let lower = request.to_ascii_lowercase();
        assert!(
            lower.contains(&format!("user-agent: kunlun-quote/{}", env!("CARGO_PKG_VERSION"))),
            "the default user agent names the service: {request}"
        );
        assert!(!lower.contains("referer:"), "no referer by default: {request}");
        // Nothing listens on the port any more: a connection anomaly.
        match tx.fetch(&req).await {
            FetchOutcome::Anomaly {
                kind, http_status: 0, ..
            } => assert!(matches!(kind, AnomalyKind::Connect | AnomalyKind::Timeout), "{kind:?}"),
            other => panic!("expected an anomaly, got {other:?}"),
        }
        // A referer is sent when configured.
        let with_referer = SourceConfig {
            tencent: TencentEndpoint {
                referer: "https://example.invalid/".into(),
                ..TencentEndpoint::default()
            },
            ..SourceConfig::default()
        };
        assert!(TencentKline::new(&with_referer, &BLOCK, tz()).is_ok());
        let bad = SourceConfig {
            tencent: TencentEndpoint {
                referer: "bad\nvalue".into(),
                ..TencentEndpoint::default()
            },
            ..SourceConfig::default()
        };
        assert!(TencentKline::new(&bad, &BLOCK, tz()).is_err());
    }
}
