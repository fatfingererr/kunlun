//! `file` sources of the instrument master: recorded answers in `[markets.cna.instruments]
//! files_dir`, for development, the compose host without internet access and end-to-end tests.
//!
//! | File | Format | Source |
//! |---|---|---|
//! | `clist_{board}.json` (`clist_sse_main.json`, `clist_star.json`, …) | one answer of Eastmoney's list endpoint holding every row of the board ([`super::eastmoney`]) | [`FileClist`] |
//! | `exdiv_{YYYYMMDD}.json` | one answer of the ex-dividend list of that day ([`super::exdiv`]); absent: no ex-date that day | [`FileExdiv`] |
//! | `industries.json` | `{"industries":{"银行·股份制银行":["000001","600000"]}}`: the codes of each industry, named `group·industry` or by one name | [`FileIndustries`] |
//!
//! The files are read again at every attempt, so replacing them changes the next version. A
//! board's file is its only page: page 1 holds every row of the file and its row count is the
//! total; a missing or unreadable file is a failed page.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Instant;

use async_trait::async_trait;
use chrono::NaiveDate;
use kunlun_common::instrument::Board;
use serde::Deserialize;

use super::eastmoney::parse_page;
use super::source::{
    ExdivRow, ExdivSource, IndustryNode, IndustrySource, NodesOutcome, PageOutcome, PageSource, Paging, RawInstrument,
};
use crate::markets::cna::source::AnomalyKind;

/// The file of `board` in `dir`.
pub fn clist_file(dir: &std::path::Path, board: Board) -> PathBuf {
    dir.join(format!("clist_{}.json", board.as_str()))
}

/// The ex-dividend file of `day` in `dir`.
pub fn exdiv_file(dir: &std::path::Path, day: NaiveDate) -> PathBuf {
    dir.join(format!("exdiv_{}.json", day.format("%Y%m%d")))
}

/// Recorded list answers, one file per board.
pub struct FileClist {
    dir: PathBuf,
}

impl FileClist {
    /// The source of the files in `dir`.
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }
}

#[async_trait]
impl PageSource for FileClist {
    fn name(&self) -> &'static str {
        "file"
    }

    fn paging(&self) -> Paging {
        Paging::PerBoard
    }

    async fn page(&self, board: Option<Board>, page: u32) -> PageOutcome {
        let started = Instant::now();
        let path = clist_file(&self.dir, board.unwrap_or(Board::SseMain));
        let body = match tokio::fs::read(&path).await {
            Ok(b) => b,
            Err(e) => {
                return PageOutcome::Anomaly {
                    kind: AnomalyKind::Body,
                    http_status: 0,
                    detail: format!("{}: {e}", path.display()),
                };
            }
        };
        match parse_page(&String::from_utf8_lossy(&body)) {
            Ok((rows, _)) => {
                let total = u32::try_from(rows.len()).ok();
                let rows = if page == 1 { rows } else { Vec::new() };
                PageOutcome::Rows {
                    rows,
                    total,
                    http_status: 200,
                    elapsed_ms: u32::try_from(started.elapsed().as_millis()).unwrap_or(u32::MAX),
                }
            }
            Err(e) => PageOutcome::Anomaly {
                kind: AnomalyKind::Body,
                http_status: 0,
                detail: format!("{}: {e}", path.display()),
            },
        }
    }
}

/// Recorded ex-dividend lists, one file per day.
pub struct FileExdiv {
    dir: PathBuf,
}

impl FileExdiv {
    /// The source of the files in `dir`.
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }
}

#[async_trait]
impl ExdivSource for FileExdiv {
    fn name(&self) -> &'static str {
        "file"
    }

    async fn day(&self, day: NaiveDate) -> Result<Vec<ExdivRow>, String> {
        let path = exdiv_file(&self.dir, day);
        match tokio::fs::read(&path).await {
            Ok(body) => super::exdiv::parse_page(&String::from_utf8_lossy(&body), day)
                .map(|(rows, _)| rows)
                .map_err(|e| format!("{}: {e}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }
}

/// Name of the file of the industries.
pub const INDUSTRIES_FILE: &str = "industries.json";

/// The contents of the file of the industries.
#[derive(Debug, Deserialize)]
struct IndustriesFile {
    industries: BTreeMap<String, Vec<String>>,
}

/// Recorded industries, one file: every industry is one page.
pub struct FileIndustries {
    dir: PathBuf,
}

impl FileIndustries {
    /// The source of the file in `dir`.
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    async fn read(&self) -> Result<IndustriesFile, String> {
        let path = self.dir.join(INDUSTRIES_FILE);
        let body = tokio::fs::read(&path)
            .await
            .map_err(|e| format!("{}: {e}", path.display()))?;
        serde_json::from_slice(&body).map_err(|e| format!("{}: {e}", path.display()))
    }
}

#[async_trait]
impl IndustrySource for FileIndustries {
    fn name(&self) -> &'static str {
        "file"
    }

    async fn nodes(&self) -> NodesOutcome {
        let started = Instant::now();
        match self.read().await {
            Ok(file) => NodesOutcome::Nodes {
                nodes: file
                    .industries
                    .into_keys()
                    .enumerate()
                    .map(|(n, name)| IndustryNode {
                        id: format!("industry_{n}"),
                        name,
                    })
                    .collect(),
                elapsed_ms: u32::try_from(started.elapsed().as_millis()).unwrap_or(u32::MAX),
            },
            Err(detail) => NodesOutcome::Anomaly {
                kind: AnomalyKind::Body,
                http_status: 0,
                detail,
            },
        }
    }

    async fn page(&self, node: &IndustryNode, _page: u32) -> PageOutcome {
        match self.read().await {
            Ok(file) => {
                let codes = file.industries.get(&node.name).cloned().unwrap_or_default();
                PageOutcome::Rows {
                    total: u32::try_from(codes.len()).ok(),
                    rows: codes
                        .into_iter()
                        .map(|symbol| RawInstrument {
                            symbol,
                            ..RawInstrument::default()
                        })
                        .collect(),
                    http_status: 200,
                    elapsed_ms: 0,
                }
            }
            Err(detail) => PageOutcome::Anomaly {
                kind: AnomalyKind::Body,
                http_status: 0,
                detail,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_file_of_the_industries_is_one_page_each() {
        let dir = tempfile::tempdir().unwrap();
        let src = FileIndustries::new(dir.path().to_path_buf());
        assert!(matches!(src.nodes().await, NodesOutcome::Anomaly { .. }), "no file");
        std::fs::write(
            dir.path().join(INDUSTRIES_FILE),
            r#"{"as_of":"2026-11-12","industries":{"银行·股份制银行":["000001","600000"],"综合":["600051"]}}"#,
        )
        .unwrap();
        let NodesOutcome::Nodes { nodes, .. } = src.nodes().await else {
            panic!("no industries")
        };
        let names: Vec<&str> = nodes.iter().map(|n| n.name.as_str()).collect();
        assert_eq!(names, ["综合", "银行·股份制银行"]);
        let PageOutcome::Rows { rows, total, .. } = src.page(&nodes[1], 1).await else {
            panic!("not rows")
        };
        assert_eq!((rows.len(), total, rows[0].symbol.as_str()), (2, Some(2), "000001"));
    }

    #[tokio::test]
    async fn files_are_pages() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            clist_file(dir.path(), Board::Star),
            r#"{"rc":0,"data":{"total":5928,"diff":[{"f12":"688981","f14":"中芯国际","f2":"-","f18":109.31,"f292":3,"f350":131.17,"f351":87.45},{"f12":"688827","f14":"C钶锐","f2":"-","f18":108.1,"f292":3,"f350":"-","f351":"-"}]}}"#,
        )
        .unwrap();
        let src = FileClist::new(dir.path().to_path_buf());
        let PageOutcome::Rows { rows, total, .. } = src.page(Some(Board::Star), 1).await else {
            panic!("not rows")
        };
        assert_eq!((rows.len(), total), (2, Some(2)), "the file's rows are the whole board");
        let PageOutcome::Rows { rows, total, .. } = src.page(Some(Board::Star), 2).await else {
            panic!("not rows")
        };
        assert_eq!((rows.len(), total), (0, Some(2)));
        assert!(
            matches!(
                src.page(Some(Board::Chinext), 1).await,
                PageOutcome::Anomaly {
                    kind: AnomalyKind::Body,
                    ..
                }
            ),
            "a missing file"
        );
        let day = NaiveDate::from_ymd_opt(2026, 11, 12).unwrap();
        let ex = FileExdiv::new(dir.path().to_path_buf());
        assert!(ex.day(day).await.unwrap().is_empty(), "no file: no ex-date");
        std::fs::write(exdiv_file(dir.path(), day), r#"{"result":{"pages":1,"data":[{"SECURITY_CODE":"688777","EX_DIVIDEND_DATE":"2026-11-12 00:00:00","PRETAX_BONUS_RMB":1}]},"success":true}"#).unwrap();
        assert_eq!(ex.day(day).await.unwrap()[0].symbol, "688777");
        std::fs::write(exdiv_file(dir.path(), day), "not json").unwrap();
        assert!(ex.day(day).await.is_err());
        assert_eq!(exdiv_file(dir.path(), day).file_name().unwrap(), "exdiv_20261112.json");
    }
}
