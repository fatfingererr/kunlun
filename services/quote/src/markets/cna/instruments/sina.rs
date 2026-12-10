//! [`SinaNode`]: the fallback of the instrument master, Sina's node list of the Shanghai,
//! Shenzhen and Beijing A shares (`hs_a`), 100 rows a page, in code order; and [`SinaIndustries`],
//! the industries of the shares from the nodes of the Shenwan classification.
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
//!
//! # Industries
//!
//! ```text
//! GET {tree_url}
//!
//! 200 ["行情中心",[["A股",[ ... ["申万一级",[["有色金属","","sw1_240000"], ...],""],
//!                           ["申万二级",[["工业金属","","sw2_240300"], ...],""], ... ]], ... ]]
//! ```
//!
//! The tree nests lists of `[name, children]` down to leaves `[name, "", node]`. The nodes `sw1_…` and
//! `sw2_…` are the first and the second level of the classification; the two digits after the prefix
//! say which first level a second level belongs to. The shares of a second-level node come from the
//! node list above with its name in place of `hs_a`, and their industry is written
//! `有色金属·工业金属` ([`industry_nodes`]).

use async_trait::async_trait;
use kunlun_common::instrument::Board;
use serde_json::Value;

use super::eastmoney::{decimal, get, http_client, text};
use super::source::{
    IndustryNode, IndustrySource, NodesOutcome, PageOutcome, PageSource, Paging, RawInstrument, PAGE_ROWS,
};
use crate::markets::cna::source::sina::snippet;
use crate::markets::cna::source::AnomalyKind;

/// The node of every A share.
pub const ALL_SHARES: &str = "hs_a";
/// What the first and the second level of the classification begin with.
const LEVELS: (&str, &str) = ("sw1_", "sw2_");
/// What stands between the two levels of an industry's name.
pub const LEVEL_SEPARATOR: &str = "·";

/// Request URL of page `page` of `node`.
pub fn node_url(base_url: &str, node: &str, page: u32) -> String {
    format!("{base_url}?page={page}&num={PAGE_ROWS}&sort=symbol&asc=1&node={node}&symbol=&_s_r_a=init")
}

/// Collects the leaves `[name, _, node]` of the two levels below `v`.
fn leaves<'a>(v: &'a Value, out: &mut Vec<(&'a str, &'a str)>) {
    let Value::Array(items) = v else {
        return;
    };
    if let [Value::String(name), _, Value::String(node), ..] = items.as_slice() {
        if node.starts_with(LEVELS.0) || node.starts_with(LEVELS.1) {
            out.push((name.trim(), node));
            return;
        }
    }
    items.iter().for_each(|i| leaves(i, out));
}

/// The industries of the tree `body`: every node of the second level, in the order of the tree, named
/// after both levels; one name where both are the same. An error for a body that is not the tree, or
/// one without the second level.
pub fn industry_nodes(body: &str) -> Result<Vec<IndustryNode>, String> {
    let tree: Value = serde_json::from_str(body.trim()).map_err(|e| format!("{e}: {}", snippet(body.trim())))?;
    let mut found = Vec::new();
    leaves(&tree, &mut found);
    let group_of = |node: &str| node.get(4..6).map(str::to_string);
    let groups: std::collections::BTreeMap<String, &str> = found
        .iter()
        .filter(|(_, node)| node.starts_with(LEVELS.0))
        .filter_map(|(name, node)| Some((group_of(node)?, *name)))
        .collect();
    let mut nodes: Vec<IndustryNode> = Vec::new();
    for (name, node) in found.iter().filter(|(_, n)| n.starts_with(LEVELS.1)) {
        // `银行Ⅱ` is the second level that has the name of the first.
        let own = name.trim_end_matches(['Ⅱ', 'Ⅲ']);
        let group = group_of(node).and_then(|g| groups.get(&g).copied());
        let name = match group.filter(|g| *g != own) {
            Some(group) => format!("{group}{LEVEL_SEPARATOR}{own}"),
            None => own.to_string(),
        };
        if !own.is_empty() && !nodes.iter().any(|n| n.id == *node) {
            nodes.push(IndustryNode {
                id: node.to_string(),
                name,
            });
        }
    }
    if nodes.is_empty() {
        return Err(format!("no industries in the tree: {}", snippet(body.trim())));
    }
    Ok(nodes)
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
        match get(&self.client, &node_url(&self.base_url, ALL_SHARES, page)).await {
            Ok((status, body, elapsed_ms)) => classify(status, &body, &self.block_statuses, elapsed_ms),
            Err(o) => o,
        }
    }
}

/// The industries of the shares from Sina's tree and node lists over HTTP(S).
pub struct SinaIndustries {
    list: SinaNode,
    tree_url: String,
}

impl SinaIndustries {
    /// The source of the tree at `tree_url` whose shares `list` gives; makes no request.
    pub fn new(list: SinaNode, tree_url: &str) -> Self {
        Self {
            list,
            tree_url: tree_url.to_string(),
        }
    }
}

#[async_trait]
impl IndustrySource for SinaIndustries {
    fn name(&self) -> &'static str {
        "sina"
    }

    async fn nodes(&self) -> NodesOutcome {
        let failed = |o: PageOutcome| match o {
            PageOutcome::Anomaly {
                kind,
                http_status,
                detail,
            } => NodesOutcome::Anomaly {
                kind,
                http_status,
                detail,
            },
            PageOutcome::Rows { http_status, .. } => NodesOutcome::Anomaly {
                kind: AnomalyKind::Body,
                http_status,
                detail: "not the tree".into(),
            },
        };
        let (status, body, elapsed_ms) = match get(&self.list.client, &self.tree_url).await {
            Ok(answer) => answer,
            Err(o) => return failed(o),
        };
        let text = String::from_utf8_lossy(&body);
        if status != 200 {
            // The statuses mean the same as for a page.
            return failed(classify(status, &body, &self.list.block_statuses, elapsed_ms));
        }
        match industry_nodes(&text) {
            Ok(nodes) => NodesOutcome::Nodes { nodes, elapsed_ms },
            Err(detail) => NodesOutcome::Anomaly {
                kind: AnomalyKind::Body,
                http_status: status,
                detail,
            },
        }
    }

    async fn page(&self, node: &IndustryNode, page: u32) -> PageOutcome {
        match get(&self.list.client, &node_url(&self.list.base_url, &node.id, page)).await {
            Ok((status, body, elapsed_ms)) => classify(status, &body, &self.list.block_statuses, elapsed_ms),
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
            node_url("https://example.invalid/node", ALL_SHARES, 2),
            "https://example.invalid/node?page=2&num=100&sort=symbol&asc=1&node=hs_a&symbol=&_s_r_a=init"
        );
    }

    /// A tree shaped like the source's: other groups beside the two levels, leaves with and without
    /// more fields, the second level before and after its first.
    pub(crate) const TREE: &str = r#"["行情中心",[["A股",[
        ["新浪行业",[["玻璃行业","","new_blhy"]],""],
        ["申万一级",[["银行","","sw1_480000"],["有色金属","","sw1_240000"],["综合","","sw1_510000"]],"","x"],
        ["申万二级",[["工业金属","","sw2_240300"],["股份制银行Ⅱ","","sw2_480300"],["综合Ⅱ","","sw2_510100"],
                    ["没有上级","","sw2_990100"],["工业金属","","sw2_240300"]],""],
        ["申万三级",[["铜","","sw3_240303"]],""]]],["指数",[]]]]"#;

    #[test]
    fn the_second_level_is_named_after_both() {
        let nodes = industry_nodes(TREE).unwrap();
        let named: Vec<(&str, &str)> = nodes.iter().map(|n| (n.id.as_str(), n.name.as_str())).collect();
        assert_eq!(
            named,
            [
                ("sw2_240300", "有色金属·工业金属"),
                ("sw2_480300", "银行·股份制银行"),
                ("sw2_510100", "综合"),
                ("sw2_990100", "没有上级")
            ]
        );
        assert!(industry_nodes("null").is_err());
        assert!(industry_nodes("<html>").is_err());
        assert!(
            industry_nodes(r#"["行情中心",[["A股",[]]]]"#)
                .unwrap_err()
                .contains("no industries"),
            "a tree without them"
        );
    }
}
