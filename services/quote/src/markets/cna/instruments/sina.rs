//! [`SinaNode`]: the fallback of the instrument master, Sina's node list of the Shanghai,
//! Shenzhen and Beijing A shares (`hs_a`), 100 rows a page, in code order.
//!
//! ```text
//! GET {node_url}?page=1&num=100&sort=symbol&asc=1&node=hs_a&symbol=&_s_r_a=init
//! Referer: <[markets.cna.instruments.sina] referer>
//!
//! 200 [{"symbol":"sh600000","code":"600000","name":"浦发银行","trade":"10.190","settlement":"10.170",...}, ...]
//! ```
//!
//! | Field | Meaning |
//! |---|---|
//! | `code` / `name` | code / short name (escaped as `\uXXXX`, so the body is ASCII although it is declared GBK) |
//! | `trade` | last price; `0` without a trade |
//! | `settlement` | previous close of the source's day |
//!
//! The list has no limits, listing dates or trading status: the board comes from the code
//! ([`kunlun_common::instrument::board_of`]), codes of boards not collected are dropped, and
//! kunlun computes the limits. A page shorter than 100 rows (or `null`, or `[]`) ends the list.

use async_trait::async_trait;
use kunlun_common::instrument::Board;
use serde_json::Value;

use super::eastmoney::{decimal, get, http_client, text};
use super::source::{PageOutcome, PageSource, Paging, RawInstrument, PAGE_ROWS};
use crate::markets::cna::source::sina::snippet;
use crate::markets::cna::source::AnomalyKind;

/// Request URL of page `page`.
pub fn node_url(base_url: &str, page: u32) -> String {
    format!("{base_url}?page={page}&num={PAGE_ROWS}&sort=symbol&asc=1&node=hs_a&symbol=&_s_r_a=init")
}

/// A price of a node entry; `None` when missing or zero.
fn price(v: Option<&Value>) -> Option<String> {
    decimal(v).filter(|p| p.bytes().any(|b| (b'1'..=b'9').contains(&b)))
}

/// The rows of a node answer body; an error for a body that is not the node JSON.
pub fn parse_page(body: &str) -> Result<Vec<RawInstrument>, String> {
    let trimmed = body.trim();
    if trimmed == "null" || trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let v: Value = serde_json::from_str(trimmed).map_err(|e| format!("{e}: {}", snippet(trimmed)))?;
    let Value::Array(entries) = v else {
        return Err(format!("not a list: {}", snippet(trimmed)));
    };
    Ok(entries
        .iter()
        .filter_map(|e| {
            Some(RawInstrument {
                symbol: text(e.get("code"))?,
                board: None,
                name: text(e.get("name")).unwrap_or_default(),
                last: price(e.get("trade")),
                prev_close: price(e.get("settlement")),
                ..RawInstrument::default()
            })
        })
        .collect())
}

/// Classify one answer.
pub fn classify(http_status: u16, body: &[u8], block_statuses: &[u16], elapsed_ms: u32) -> PageOutcome {
    let text = String::from_utf8_lossy(body);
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
        Ok(rows) => PageOutcome::Rows {
            rows,
            total: None,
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

/// Sina's node list over HTTP(S).
pub struct SinaNode {
    client: reqwest::Client,
    base_url: String,
    block_statuses: Vec<u16>,
}

impl SinaNode {
    /// A source of `base_url` with the headers and timeout given; makes no request.
    pub fn new(
        base_url: &str,
        user_agent: &str,
        referer: &str,
        timeout_ms: u64,
        block_statuses: &[u16],
    ) -> Result<Self, String> {
        let client = http_client(user_agent, referer, timeout_ms, "[markets.cna.instruments.sina]")?;
        Ok(Self {
            client,
            base_url: base_url.to_string(),
            block_statuses: block_statuses.to_vec(),
        })
    }
}

#[async_trait]
impl PageSource for SinaNode {
    fn name(&self) -> &'static str {
        "sina"
    }

    fn paging(&self) -> Paging {
        Paging::Whole
    }

    async fn page(&self, _board: Option<Board>, page: u32) -> PageOutcome {
        match get(&self.client, &node_url(&self.base_url, page)).await {
            Ok((status, body, elapsed_ms)) => classify(status, &body, &self.block_statuses, elapsed_ms),
            Err(o) => o,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Entries shaped like the node's: escaped names, prices as strings, a share without a trade.
    const PAGE: &str = r#"[{"symbol":"bj920002","code":"920002","name":"万达轴承","trade":"49.920","pricechange":-0.66,"changepercent":-1.305,"buy":"49.920","sell":"49.930","settlement":"50.580","open":"50.450","high":"51.500","low":"49.730","volume":915788,"amount":46033936,"ticktime":"11:34:59","per":36.174,"pb":4.075,"mktcap":318011.14176,"nmc":222628.987776,"turnoverratio":2.05347},
        {"symbol":"sh600000","code":"600000","name":"浦发银行","trade":"10.190","settlement":"10.170","volume":1,"ticktime":"15:00:00"},
        {"symbol":"sz000002","code":"000002","name":"万  科Ａ","trade":"0.000","settlement":"3.200","volume":0,"ticktime":"15:00:00"}]"#;

    #[test]
    fn node_pages_parse() {
        let rows = parse_page(PAGE).unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(
            (
                rows[0].symbol.as_str(),
                rows[0].name.as_str(),
                rows[0].last.as_deref(),
                rows[0].prev_close.as_deref()
            ),
            ("920002", "万达轴承", Some("49.920"), Some("50.580"))
        );
        assert_eq!(
            (
                rows[2].name.as_str(),
                rows[2].last.as_deref(),
                rows[2].prev_close.as_deref()
            ),
            ("万  科Ａ", None, Some("3.200")),
            "no trade: no last price"
        );
        assert!(rows
            .iter()
            .all(|r| r.limit_up.is_none() && r.list_date.is_none() && r.trade_status.is_none() && r.board.is_none()));
        assert!(parse_page("null").unwrap().is_empty());
        assert!(parse_page("[]").unwrap().is_empty());
        assert!(parse_page(r#"{"error":1}"#).is_err());
        assert!(matches!(
            classify(200, PAGE.as_bytes(), &[456], 3),
            PageOutcome::Rows { total: None, .. }
        ));
        assert!(matches!(
            classify(456, b"", &[456], 3),
            PageOutcome::Anomaly {
                kind: AnomalyKind::Blocked(456),
                ..
            }
        ));
        assert_eq!(
            node_url("https://example.invalid/node", 2),
            "https://example.invalid/node?page=2&num=100&sort=symbol&asc=1&node=hs_a&symbol=&_s_r_a=init"
        );
    }
}
