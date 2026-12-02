//! The answer format of the ex-dividend list of Eastmoney's data center (`RPT_SHAREBONUS_DET`,
//! [`parse_page`]), which the `file` source of the instrument master reads as well, and, with the
//! cargo feature `cn-vendor-sources`, `EastmoneyExdiv`: the day's list from the data center, one
//! request a day (more pages only for a long list).
//!
//! ```text
//! GET {exdiv_url}?reportName=RPT_SHAREBONUS_DET&columns=SECURITY_CODE,SECURITY_NAME_ABBR,EX_DIVIDEND_DATE,PRETAX_BONUS_RMB,BONUS_IT_RATIO,BONUS_RATIO,IT_RATIO
//!     &pageNumber=1&pageSize=500&sortColumns=SECURITY_CODE&sortTypes=1&filter=(EX_DIVIDEND_DATE%3D%272026-11-12%27)
//! Referer: <[markets.cna.instruments.eastmoney] exdiv_referer>
//!
//! 200 {"result":{"pages":1,"data":[{"SECURITY_CODE":"688777","SECURITY_NAME_ABBR":"中控技术","EX_DIVIDEND_DATE":"2026-11-12 00:00:00",
//!      "PRETAX_BONUS_RMB":1,"BONUS_IT_RATIO":null,"BONUS_RATIO":null,"IT_RATIO":null}],"count":1},"success":true,"code":0}
//! 200 {"result":null,"success":false,"message":"返回数据为空","code":9201}        (no ex-date that day)
//! ```
//!
//! | Column | Meaning |
//! |---|---|
//! | `PRETAX_BONUS_RMB` | cash per 10 shares before tax (CNY) |
//! | `BONUS_IT_RATIO` | bonus and converted shares per 10 shares (`BONUS_RATIO` + `IT_RATIO` when absent) |
//!
//! Rights issues are not in the list. The list corrects the base price of a share whose limits
//! kunlun computes on its ex-date ([`kunlun_common::instrument::reference_price_m`]) and sets its
//! ex-dividend and ex-rights flags.

#[cfg(feature = "cn-vendor-sources")]
use async_trait::async_trait;
use chrono::NaiveDate;
use kunlun_common::market::{parse_scaled, Price};
use serde_json::Value;

use super::eastmoney::{decimal, text};
#[cfg(feature = "cn-vendor-sources")]
use super::eastmoney::{get, http_client};
use super::source::ExdivRow;
#[cfg(feature = "cn-vendor-sources")]
use super::source::{ExdivSource, PageOutcome};
use crate::markets::cna::source::sina::snippet;

/// Rows per page asked for.
#[cfg(feature = "cn-vendor-sources")]
pub const EXDIV_PAGE_SIZE: u32 = 500;
/// Most pages read.
#[cfg(feature = "cn-vendor-sources")]
pub const EXDIV_MAX_PAGES: u32 = 10;

/// Request URL of page `page` of the list of `day`.
#[cfg(feature = "cn-vendor-sources")]
pub fn exdiv_url(base_url: &str, day: NaiveDate, page: u32) -> String {
    format!(
        "{base_url}?reportName=RPT_SHAREBONUS_DET&columns=SECURITY_CODE,SECURITY_NAME_ABBR,EX_DIVIDEND_DATE,PRETAX_BONUS_RMB,BONUS_IT_RATIO,BONUS_RATIO,IT_RATIO&pageNumber={page}&pageSize={EXDIV_PAGE_SIZE}&sortColumns=SECURITY_CODE&sortTypes=1&filter=(EX_DIVIDEND_DATE%3D%27{}%27)",
        day.format("%Y-%m-%d")
    )
}

fn amount(v: Option<&Value>) -> Result<Option<Price>, String> {
    let Some(t) = decimal(v) else {
        return Ok(None);
    };
    let (m, s) = parse_scaled(&t).map_err(|e| format!("amount {t:?}: {e}"))?;
    Ok(Price::new(m, s))
}

/// The entries of `day` and the number of pages of a list answer body.
pub fn parse_page(body: &str, day: NaiveDate) -> Result<(Vec<ExdivRow>, u32), String> {
    let v: Value = serde_json::from_str(body.trim()).map_err(|e| format!("{e}: {}", snippet(body)))?;
    let Some(result) = v.get("result") else {
        return Err(format!("no result: {}", snippet(body)));
    };
    if result.is_null() {
        return Ok((Vec::new(), 0));
    }
    let pages = result
        .get("pages")
        .and_then(Value::as_u64)
        .and_then(|p| u32::try_from(p).ok())
        .unwrap_or(1);
    let iso = day.format("%Y-%m-%d").to_string();
    let mut out = Vec::new();
    for e in result
        .get("data")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
    {
        let Some(symbol) = text(e.get("SECURITY_CODE")) else {
            continue;
        };
        if text(e.get("EX_DIVIDEND_DATE")).is_some_and(|d| !d.starts_with(&iso)) {
            continue;
        }
        let cash = amount(e.get("PRETAX_BONUS_RMB"))?.unwrap_or(Price::ZERO);
        let shares = match amount(e.get("BONUS_IT_RATIO"))? {
            Some(s) => s,
            None => {
                let parts = [amount(e.get("BONUS_RATIO"))?, amount(e.get("IT_RATIO"))?];
                sum(parts.into_iter().flatten())
            }
        };
        out.push(ExdivRow {
            symbol,
            cash_per_10: cash,
            shares_per_10: shares,
        });
    }
    Ok((out, pages))
}

fn sum(parts: impl Iterator<Item = Price>) -> Price {
    parts.fold(Price::ZERO, |acc, p| {
        let scale = acc.scale.max(p.scale);
        let (a, b) = (acc.rescale(scale), p.rescale(scale));
        match (a, b) {
            (Some(a), Some(b)) => Price::new(a.mantissa.saturating_add(b.mantissa), scale).unwrap_or(acc),
            _ => acc,
        }
    })
}

/// Eastmoney's ex-dividend list over HTTP(S).
#[cfg(feature = "cn-vendor-sources")]
pub struct EastmoneyExdiv {
    client: reqwest::Client,
    base_url: String,
}

#[cfg(feature = "cn-vendor-sources")]
impl EastmoneyExdiv {
    /// A source of `base_url` with the headers and timeout given; makes no request.
    pub fn new(base_url: &str, user_agent: &str, referer: &str, timeout_ms: u64) -> Result<Self, String> {
        let client = http_client(user_agent, referer, timeout_ms, "[markets.cna.instruments.eastmoney]")?;
        Ok(Self {
            client,
            base_url: base_url.to_string(),
        })
    }
}

#[cfg(feature = "cn-vendor-sources")]
#[async_trait]
impl ExdivSource for EastmoneyExdiv {
    fn name(&self) -> &'static str {
        "eastmoney"
    }

    async fn day(&self, day: NaiveDate) -> Result<Vec<ExdivRow>, String> {
        let mut out = Vec::new();
        let mut page = 1;
        loop {
            let (status, body, _) = match get(&self.client, &exdiv_url(&self.base_url, day, page)).await {
                Ok(r) => r,
                Err(PageOutcome::Anomaly { kind, detail, .. }) => {
                    return Err(format!("{} {detail}", kind.as_str()));
                }
                Err(PageOutcome::Rows { .. }) => {
                    return Err("no answer".into());
                }
            };
            if status != 200 {
                return Err(format!("http {status}: {}", snippet(&String::from_utf8_lossy(&body))));
            }
            let (rows, pages) = parse_page(&String::from_utf8_lossy(&body), day)?;
            out.extend(rows);
            if page >= pages.min(EXDIV_MAX_PAGES) {
                return Ok(out);
            }
            page += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 11, 12).unwrap()
    }

    /// The day's list as the data center answers it: cash only, fractional cash, bonus shares.
    const LIST: &str = r#"{"version":"bb0f3061c69421edf0cefacf5ce09b18","result":{"pages":1,"data":[
        {"SECURITY_CODE":"301608","SECURITY_NAME_ABBR":"博实结","EX_DIVIDEND_DATE":"2026-11-12 00:00:00","PRETAX_BONUS_RMB":0.754,"BONUS_IT_RATIO":null,"BONUS_RATIO":null,"IT_RATIO":null},
        {"SECURITY_CODE":"603998","SECURITY_NAME_ABBR":"方盛制药","EX_DIVIDEND_DATE":"2026-11-12 00:00:00","PRETAX_BONUS_RMB":1,"BONUS_IT_RATIO":null,"BONUS_RATIO":null,"IT_RATIO":null},
        {"SECURITY_CODE":"688777","SECURITY_NAME_ABBR":"中控技术","EX_DIVIDEND_DATE":"2026-11-12 00:00:00","PRETAX_BONUS_RMB":1,"BONUS_IT_RATIO":null,"BONUS_RATIO":null,"IT_RATIO":null},
        {"SECURITY_CODE":"300999","SECURITY_NAME_ABBR":"某某科技","EX_DIVIDEND_DATE":"2026-11-12 00:00:00","PRETAX_BONUS_RMB":2.5,"BONUS_IT_RATIO":null,"BONUS_RATIO":3,"IT_RATIO":1.5},
        {"SECURITY_CODE":"000999","SECURITY_NAME_ABBR":"另一天","EX_DIVIDEND_DATE":"2026-11-13 00:00:00","PRETAX_BONUS_RMB":1,"BONUS_IT_RATIO":null,"BONUS_RATIO":null,"IT_RATIO":null}],"count":5},
        "success":true,"message":"ok","code":0}"#;

    #[test]
    fn lists_parse() {
        let (rows, pages) = parse_page(LIST, day()).unwrap();
        assert_eq!((rows.len(), pages), (4, 1), "another day's entry is dropped");
        let p = |m, s| Price::new(m, s).unwrap();
        assert_eq!(
            rows[0],
            ExdivRow {
                symbol: "301608".into(),
                cash_per_10: p(754, 3),
                shares_per_10: Price::ZERO
            }
        );
        assert_eq!((rows[2].symbol.as_str(), rows[2].cash_per_10), ("688777", p(1, 0)));
        assert_eq!(
            (rows[3].cash_per_10, rows[3].shares_per_10),
            (p(25, 1), p(45, 1)),
            "bonus plus converted shares"
        );
        // No ex-date that day.
        assert_eq!(
            parse_page(
                r#"{"version":null,"result":null,"success":false,"message":"返回数据为空","code":9201}"#,
                day()
            )
            .unwrap(),
            (vec![], 0)
        );
        assert!(parse_page("<html></html>", day()).is_err());
        assert!(parse_page(
            r#"{"result":{"pages":1,"data":[{"SECURITY_CODE":"600000","PRETAX_BONUS_RMB":1e30}]}}"#,
            day()
        )
        .is_err());
        assert!(parse_page(r#"{"success":true}"#, day()).is_err());
    }

    #[cfg(feature = "cn-vendor-sources")]
    #[test]
    fn request_urls() {
        assert_eq!(
            exdiv_url("https://example.invalid/exdiv", day(), 1),
            "https://example.invalid/exdiv?reportName=RPT_SHAREBONUS_DET&columns=SECURITY_CODE,SECURITY_NAME_ABBR,EX_DIVIDEND_DATE,PRETAX_BONUS_RMB,BONUS_IT_RATIO,BONUS_RATIO,IT_RATIO&pageNumber=1&pageSize=500&sortColumns=SECURITY_CODE&sortTypes=1&filter=(EX_DIVIDEND_DATE%3D%272026-11-12%27)"
        );
    }
}
