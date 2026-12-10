//! Sources of the instrument master: the [`PageSource`], [`ExdivSource`] and [`IndustrySource`]
//! interfaces, the raw rows they give, the pace of the requests, and the collection of every page of
//! an attempt ([`collect`]) under the primary source's circuit breaker and of the industries
//! ([`collect_industries`]) under one of their own.
//!
//! | Source | Pages | Gives |
//! |---|---|---|
//! | `eastmoney::EastmoneyClist` (vendor feature) | per board (`fs` filter), 100 rows a page, until `total` | code, name, last and previous close, limits, listing date, share counts, industry, trading status |
//! | `sina::SinaNode` (vendor feature) | the whole `hs_a` node, 100 rows a page, until a short page | code, name, last and previous close (the board comes from the code) |
//! | [`super::file::FileClist`] | per board, one recorded Eastmoney page each (`clist_{board}.json`) | as Eastmoney |
//! | `exdiv::EastmoneyExdiv` (vendor feature), [`super::file::FileExdiv`] | the day's ex-dividend list | cash and shares per 10 shares |
//! | `sina::SinaIndustries` (vendor feature), [`super::file::FileIndustries`] | the tree of the industries, then the shares of each, 100 rows a page, until a short page | the industry of each code |
//!
//! A page that fails (transport, HTTP status, unreadable answer, a page that ends before the
//! announced total) counts on the breaker and is asked again after the pace; once the breaker
//! opens (`trip_after` failures in a row, or a blocking status at once) the attempt stops using
//! the source.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use chrono::NaiveDate;
use kunlun_common::instrument::{board_of, Board, MAX_INDUSTRY_CHARS};
use kunlun_common::market::Price;
use tokio::time::Instant;

use crate::core::clock::Clock;
use crate::markets::cna::breaker::Breaker;
use crate::markets::cna::source::AnomalyKind;
use crate::metrics::QuoteMetrics;
use crate::store::rows::FetchLogRow;
use crate::store::Store;

/// Rows of a full page of the list sources.
pub const PAGE_ROWS: usize = 100;
/// Most pages one board (or the whole Sina node) may take.
pub const MAX_PAGES: u32 = 200;
/// Longest detail of a fetch-log row of the master (characters).
const DETAIL_CHARS: usize = 200;

/// How a source pages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Paging {
    /// Each board on its own pages, until the announced total.
    PerBoard,
    /// One list of every board, until a short page.
    Whole,
}

/// One instrument as a source gives it, prices as the source's decimal strings.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RawInstrument {
    /// Six-digit code.
    pub symbol: String,
    /// Board (of the request, or of the code).
    pub board: Option<Board>,
    /// Short name as given.
    pub name: String,
    /// Last price; `None` when the source has none (`-`, or 0 on Sina).
    pub last: Option<String>,
    /// Previous close of the source's day.
    pub prev_close: Option<String>,
    /// Upper limit; `None` without one (`-`).
    pub limit_up: Option<String>,
    /// Lower limit.
    pub limit_down: Option<String>,
    /// Listing date `YYYYMMDD`.
    pub list_date: Option<u32>,
    /// Total shares.
    pub total_shares: Option<i64>,
    /// Shares in free float.
    pub float_shares: Option<i64>,
    /// Industry.
    pub industry: Option<String>,
    /// Trading status code of the source (Eastmoney `f292`: 3 trading, 7 delisted, 9 not listed
    /// yet); `None` when the source has no status.
    pub trade_status: Option<i64>,
}

/// One ex-dividend entry of a day.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExdivRow {
    /// Six-digit code.
    pub symbol: String,
    /// Cash per 10 shares before tax (CNY).
    pub cash_per_10: Price,
    /// Bonus and converted shares per 10 shares.
    pub shares_per_10: Price,
}

/// The answer to one page request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PageOutcome {
    /// Rows (possibly none: past the end).
    Rows {
        /// The page's rows.
        rows: Vec<RawInstrument>,
        /// Rows of the whole list (per-board sources).
        total: Option<u32>,
        /// HTTP status.
        http_status: u16,
        /// Duration (milliseconds).
        elapsed_ms: u32,
    },
    /// A failed request.
    Anomaly {
        /// What failed.
        kind: AnomalyKind,
        /// HTTP status; 0 without an answer.
        http_status: u16,
        /// Description.
        detail: String,
    },
}

/// A list source of the instrument master.
#[async_trait]
pub trait PageSource: Send + Sync {
    /// Name in the store, the logs and the views (`eastmoney`, `sina`, `file`).
    fn name(&self) -> &'static str;

    /// How the source pages.
    fn paging(&self) -> Paging;

    /// Page `page` (from 1) of `board` (per-board sources) or of the whole list.
    async fn page(&self, board: Option<Board>, page: u32) -> PageOutcome;
}

/// A source of the day's ex-dividend list.
#[async_trait]
pub trait ExdivSource: Send + Sync {
    /// Name in the logs.
    fn name(&self) -> &'static str;

    /// Every share with an ex-date on `day`; an error when the list cannot be read.
    async fn day(&self, day: NaiveDate) -> Result<Vec<ExdivRow>, String>;
}

/// One industry of an [`IndustrySource`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndustryNode {
    /// What the source calls it in a request.
    pub id: String,
    /// Its name as the master stores it: `group·industry`, or one name alone.
    pub name: String,
}

/// The answer to a request for the industries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NodesOutcome {
    /// The industries.
    Nodes {
        /// Every industry.
        nodes: Vec<IndustryNode>,
        /// Duration (milliseconds).
        elapsed_ms: u32,
    },
    /// A failed request.
    Anomaly {
        /// What failed.
        kind: AnomalyKind,
        /// HTTP status; 0 without an answer.
        http_status: u16,
        /// Description.
        detail: String,
    },
}

/// A source of the industries of the shares.
#[async_trait]
pub trait IndustrySource: Send + Sync {
    /// Name in the logs and the views.
    fn name(&self) -> &'static str;

    /// Every industry.
    async fn nodes(&self) -> NodesOutcome;

    /// Page `page` (from 1) of the shares of `node`; only their codes are read.
    async fn page(&self, node: &IndustryNode, page: u32) -> PageOutcome;
}

/// Random jitter from -1 to 1 of the waits.
pub type JitterFn = Arc<dyn Fn() -> f64 + Send + Sync>;

/// The pace of an attempt's requests: at least `min_interval` (± `jitter_pct`) between two.
pub struct Pacer {
    min_interval: Duration,
    jitter_pct: u8,
    jitter: JitterFn,
    last: Mutex<Option<Instant>>,
}

impl Pacer {
    /// A pacer of `min_interval_ms` with up to `jitter_pct` jitter drawn from `jitter`.
    pub fn new(min_interval_ms: u64, jitter_pct: u8, jitter: JitterFn) -> Self {
        Self {
            min_interval: Duration::from_millis(min_interval_ms),
            jitter_pct,
            jitter,
            last: Mutex::new(None),
        }
    }

    /// Wait until the next request may go out.
    pub async fn wait(&self) {
        let last = *self.last.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(last) = last {
            let j = (self.jitter)().clamp(-1.0, 1.0) * f64::from(self.jitter_pct) / 100.0;
            let gap = self.min_interval.mul_f64((1.0 + j).max(0.0));
            let at = last + gap;
            if at > Instant::now() {
                tokio::time::sleep_until(at).await;
            }
        }
        *self.last.lock().unwrap_or_else(|p| p.into_inner()) = Some(Instant::now());
    }
}

/// Why the collection of a source stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CollectError {
    /// The breaker opened (or was open): the source is paused.
    Tripped(String),
    /// More pages than [`MAX_PAGES`].
    TooManyPages(String),
}

impl CollectError {
    /// Description.
    pub fn reason(&self) -> &str {
        match self {
            CollectError::Tripped(r) | CollectError::TooManyPages(r) => r,
        }
    }
}

/// Where requests are recorded.
#[derive(Clone)]
pub struct Recorder {
    /// The store (fetch log); `None` records nothing.
    pub store: Option<Store>,
    /// Counters.
    pub metrics: Arc<QuoteMetrics>,
    /// Clock of the rows.
    pub clock: Clock,
}

impl Recorder {
    /// Record one request of `source` for `what` (`sse_main:p3`, `sina:p12`, `exdiv`).
    pub fn request(&self, source: &str, what: &str, started_us: i64, outcome: &PageOutcome) {
        let (result, http_status, elapsed_ms, rows, detail) = match outcome {
            PageOutcome::Rows {
                rows,
                http_status,
                elapsed_ms,
                ..
            } => ("ok", *http_status, *elapsed_ms, rows.len(), None),
            PageOutcome::Anomaly {
                kind: AnomalyKind::Blocked(_),
                http_status,
                detail,
            } => ("blocked", *http_status, 0, 0, Some(detail.clone())),
            PageOutcome::Anomaly {
                http_status, detail, ..
            } => ("anomaly", *http_status, 0, 0, Some(detail.clone())),
        };
        self.row(source, what, started_us, result, http_status, elapsed_ms, rows, detail);
    }

    /// Record one request with its parts.
    #[allow(clippy::too_many_arguments)]
    pub fn row(
        &self,
        source: &str,
        what: &str,
        started_us: i64,
        result: &str,
        http_status: u16,
        elapsed_ms: u32,
        rows: usize,
        detail: Option<String>,
    ) {
        self.metrics
            .instrument_requests
            .inc(&[("source", source), ("outcome", result)]);
        if let Some(store) = &self.store {
            store.fetch_log(FetchLogRow {
                market: kunlun_common::instrument::INSTRUMENT_MARKET,
                symbol: what.chars().take(16).collect(),
                source: source.chars().take(16).collect(),
                started_us,
                elapsed_ms,
                http_status,
                outcome: result.to_string(),
                bars_returned: u32::try_from(rows).unwrap_or(u32::MAX),
                bars_new: 0,
                bars_changed: 0,
                detail: detail.map(|d| d.chars().take(DETAIL_CHARS).collect()),
            });
        }
    }
}

/// Every row of `boards` from `src`, page by page at the pace of `pacer`, counting failed pages
/// on `breaker`. A source paused by `breaker` (or that trips it) stops the collection.
pub async fn collect(
    src: &dyn PageSource,
    boards: &[Board],
    breaker: &mut Breaker,
    pacer: &Pacer,
    rec: &Recorder,
) -> Result<Vec<RawInstrument>, CollectError> {
    let mut out = Vec::new();
    match src.paging() {
        Paging::PerBoard => {
            for board in boards {
                let list = List {
                    source: src.name(),
                    label: board.as_str(),
                };
                let rows = collect_list(&list, |p| src.page(Some(*board), p), breaker, pacer, rec).await?;
                out.extend(rows.into_iter().map(|r| RawInstrument {
                    board: Some(*board),
                    ..r
                }));
            }
        }
        Paging::Whole => {
            let list = List {
                source: src.name(),
                label: src.name(),
            };
            let rows = collect_list(&list, |p| src.page(None, p), breaker, pacer, rec).await?;
            out.extend(rows.into_iter().filter_map(|mut r| {
                let b = board_of(&r.symbol).filter(|b| boards.contains(b))?;
                r.board = Some(b);
                Some(r)
            }));
        }
    }
    Ok(out)
}

/// The industry of every code of `src`: its industries, then the shares of each, at the pace of
/// `pacer`, counting failed requests on `breaker`, which stops the collection once it opens. A code
/// in two industries has the one that comes later; a name is cut to [`MAX_INDUSTRY_CHARS`].
pub async fn collect_industries(
    src: &dyn IndustrySource,
    breaker: &mut Breaker,
    pacer: &Pacer,
    rec: &Recorder,
) -> Result<BTreeMap<String, String>, CollectError> {
    let nodes = loop {
        gate(src.name(), breaker, rec)?;
        pacer.wait().await;
        let started = rec.clock.now_us();
        match src.nodes().await {
            NodesOutcome::Nodes { nodes, elapsed_ms } => {
                rec.row(
                    src.name(),
                    "industries",
                    started,
                    "ok",
                    200,
                    elapsed_ms,
                    nodes.len(),
                    None,
                );
                breaker.success();
                break nodes;
            }
            NodesOutcome::Anomaly {
                kind,
                http_status,
                detail,
            } => {
                let outcome = PageOutcome::Anomaly {
                    kind,
                    http_status,
                    detail: detail.clone(),
                };
                rec.request(src.name(), "industries", started, &outcome);
                let reason = format!("{} industries: {} {detail}", src.name(), kind.as_str());
                if breaker.anomaly(kind, &reason, rec.clock.now_us()).is_some() {
                    return Err(CollectError::Tripped(reason));
                }
            }
        }
    };
    let mut out = BTreeMap::new();
    for node in &nodes {
        let list = List {
            source: src.name(),
            label: &node.id,
        };
        let rows = collect_list(&list, |p| src.page(node, p), breaker, pacer, rec).await?;
        let codes = rows.into_iter().map(|r| r.symbol);
        let codes = codes.filter(|c| c.len() == 6 && c.bytes().all(|b| b.is_ascii_digit()));
        let name: String = node.name.chars().take(MAX_INDUSTRY_CHARS).collect();
        out.extend(codes.map(|c| (c, name.clone())));
    }
    Ok(out)
}

/// An error while `breaker` pauses the source `name`.
fn gate(name: &str, breaker: &mut Breaker, rec: &Recorder) -> Result<(), CollectError> {
    if let crate::markets::cna::breaker::Gate::Wait(until) = breaker.gate(rec.clock.now_us()) {
        return Err(CollectError::Tripped(format!(
            "{name} is paused until {until} ({})",
            breaker.last_reason().unwrap_or("-")
        )));
    }
    Ok(())
}

/// What a list is called in the fetch log (`{label}:p{page}`), the logs and the errors.
struct List<'a> {
    source: &'a str,
    label: &'a str,
}

/// Every row of one list, its pages asked for with `ask`.
async fn collect_list<Fut>(
    list: &List<'_>,
    ask: impl Fn(u32) -> Fut,
    breaker: &mut Breaker,
    pacer: &Pacer,
    rec: &Recorder,
) -> Result<Vec<RawInstrument>, CollectError>
where
    Fut: std::future::Future<Output = PageOutcome>,
{
    let List { source, label } = list;
    let mut out: Vec<RawInstrument> = Vec::new();
    let mut page = 1u32;
    loop {
        if page > MAX_PAGES {
            return Err(CollectError::TooManyPages(format!(
                "{source} {label}: more than {MAX_PAGES} pages"
            )));
        }
        gate(source, breaker, rec)?;
        pacer.wait().await;
        let started = rec.clock.now_us();
        let mut outcome = ask(page).await;
        let what = format!("{label}:p{page}");
        if let PageOutcome::Rows {
            rows,
            total: Some(total),
            http_status,
            ..
        } = &outcome
        {
            let got = out.len() + rows.len();
            if rows.is_empty() && u32::try_from(got).unwrap_or(u32::MAX) < *total {
                outcome = PageOutcome::Anomaly {
                    kind: AnomalyKind::Body,
                    http_status: *http_status,
                    detail: format!("page {page} is empty at {got} of {total} rows"),
                };
            }
        }
        rec.request(source, &what, started, &outcome);
        match outcome {
            PageOutcome::Rows { rows, total, .. } => {
                breaker.success();
                let n = rows.len();
                out.extend(rows);
                let done = match total {
                    Some(t) => n == 0 || u32::try_from(out.len()).unwrap_or(u32::MAX) >= t,
                    None => n < PAGE_ROWS,
                };
                if done {
                    return Ok(out);
                }
                page += 1;
            }
            PageOutcome::Anomaly { kind, detail, .. } => {
                let reason = format!("{source} {what}: {} {detail}", kind.as_str());
                if breaker.anomaly(kind, &reason, rec.clock.now_us()).is_some() {
                    return Err(CollectError::Tripped(reason));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use super::*;
    use crate::config::BreakerConfig;

    /// Pages answered from a queue per board; every request is recorded.
    struct Scripted {
        paging: Paging,
        pages: Mutex<BTreeMap<Option<Board>, VecDeque<PageOutcome>>>,
        asked: Mutex<Vec<(Option<Board>, u32)>>,
    }

    impl Scripted {
        fn new(paging: Paging, pages: Vec<(Option<Board>, Vec<PageOutcome>)>) -> Self {
            Self {
                paging,
                pages: Mutex::new(pages.into_iter().map(|(b, p)| (b, p.into())).collect()),
                asked: Mutex::new(Vec::new()),
            }
        }
    }

    #[async_trait]
    impl PageSource for Scripted {
        fn name(&self) -> &'static str {
            "scripted"
        }

        fn paging(&self) -> Paging {
            self.paging
        }

        async fn page(&self, board: Option<Board>, page: u32) -> PageOutcome {
            self.asked.lock().unwrap().push((board, page));
            self.pages
                .lock()
                .unwrap()
                .get_mut(&board)
                .and_then(VecDeque::pop_front)
                .unwrap_or(PageOutcome::Rows {
                    rows: vec![],
                    total: None,
                    http_status: 200,
                    elapsed_ms: 1,
                })
        }
    }

    fn rows(prefix: &str, n: usize) -> Vec<RawInstrument> {
        (0..n)
            .map(|i| RawInstrument {
                symbol: format!("{prefix}{i:03}"),
                name: format!("股票{i}"),
                ..RawInstrument::default()
            })
            .collect()
    }

    fn page(rows: Vec<RawInstrument>, total: u32) -> PageOutcome {
        PageOutcome::Rows {
            rows,
            total: Some(total),
            http_status: 200,
            elapsed_ms: 1,
        }
    }

    fn fail(kind: AnomalyKind) -> PageOutcome {
        PageOutcome::Anomaly {
            kind,
            http_status: 502,
            detail: "bad gateway".into(),
        }
    }

    fn breaker() -> Breaker {
        Breaker::new(&BreakerConfig {
            trip_after: 3,
            block_statuses: vec![403, 429, 456],
            backoff_initial_s: 30,
            backoff_max_s: 600,
        })
    }

    fn rec() -> Recorder {
        Recorder {
            store: None,
            metrics: Arc::new(QuoteMetrics::default()),
            clock: Clock::from_fn(|| 1_794_441_600_000_000),
        }
    }

    fn pacer() -> Pacer {
        Pacer::new(1, 0, Arc::new(|| 0.0))
    }

    #[tokio::test]
    async fn boards_are_paged_to_their_total_and_failed_pages_asked_again() {
        let src = Scripted::new(
            Paging::PerBoard,
            vec![
                (
                    Some(Board::SseMain),
                    vec![
                        page(rows("600", 100), 150),
                        fail(AnomalyKind::Status(502)),
                        page(rows("601", 50), 150),
                    ],
                ),
                (Some(Board::Star), vec![page(rows("688", 30), 30)]),
            ],
        );
        let mut b = breaker();
        let r = rec();
        let out = collect(&src, &[Board::SseMain, Board::Star], &mut b, &pacer(), &r)
            .await
            .unwrap();
        assert_eq!(out.len(), 180);
        assert!(
            out[..150].iter().all(|x| x.board == Some(Board::SseMain))
                && out[150..].iter().all(|x| x.board == Some(Board::Star))
        );
        assert_eq!(
            *src.asked.lock().unwrap(),
            [
                (Some(Board::SseMain), 1),
                (Some(Board::SseMain), 2),
                (Some(Board::SseMain), 2),
                (Some(Board::Star), 1)
            ]
        );
        assert_eq!(
            (b.consecutive(), b.is_open()),
            (0, false),
            "a good page resets the count"
        );
        assert_eq!(
            r.metrics
                .instrument_requests
                .get(&[("source", "scripted"), ("outcome", "anomaly")]),
            1
        );
        assert_eq!(
            r.metrics
                .instrument_requests
                .get(&[("source", "scripted"), ("outcome", "ok")]),
            3
        );
    }

    #[tokio::test]
    async fn the_breaker_stops_a_failing_source() {
        // Three failures in a row, one of them a page that ends before its total.
        let src = Scripted::new(
            Paging::PerBoard,
            vec![(
                Some(Board::SseMain),
                vec![
                    page(rows("600", 100), 1700),
                    page(vec![], 1700),
                    fail(AnomalyKind::Timeout),
                    fail(AnomalyKind::Status(502)),
                ],
            )],
        );
        let mut b = breaker();
        let e = collect(&src, &[Board::SseMain], &mut b, &pacer(), &rec())
            .await
            .unwrap_err();
        assert!(
            matches!(&e, CollectError::Tripped(r) if r.contains("sse_main:p2")),
            "{e:?}"
        );
        assert!(b.is_open());
        // While it is open the source is not asked at all.
        let asked = src.asked.lock().unwrap().len();
        assert!(
            matches!(collect(&src, &[Board::SseMain], &mut b, &pacer(), &rec()).await, Err(CollectError::Tripped(r)) if r.contains("paused"))
        );
        assert_eq!(src.asked.lock().unwrap().len(), asked);
        // A blocking status opens it at once.
        let src = Scripted::new(
            Paging::PerBoard,
            vec![(Some(Board::Star), vec![fail(AnomalyKind::Blocked(456))])],
        );
        let mut b = breaker();
        assert!(collect(&src, &[Board::Star], &mut b, &pacer(), &rec()).await.is_err());
        assert_eq!(src.asked.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_whole_list_ends_with_a_short_page_and_keeps_the_boards_asked_for() {
        let mut first = rows("600", 50);
        first.extend(rows("920", 50));
        let src = Scripted::new(
            Paging::Whole,
            vec![(
                None,
                vec![
                    PageOutcome::Rows {
                        rows: first,
                        total: None,
                        http_status: 200,
                        elapsed_ms: 1,
                    },
                    PageOutcome::Rows {
                        rows: rows("688", 20),
                        total: None,
                        http_status: 200,
                        elapsed_ms: 1,
                    },
                ],
            )],
        );
        let out = collect(&src, &[Board::SseMain, Board::Star], &mut breaker(), &pacer(), &rec())
            .await
            .unwrap();
        assert_eq!(out.len(), 70, "BSE codes are dropped");
        assert_eq!((out[0].board, out[69].board), (Some(Board::SseMain), Some(Board::Star)));
        assert_eq!(*src.asked.lock().unwrap(), [(None, 1), (None, 2)]);
    }

    /// Two industries, the first of them over two pages; the first request for them fails.
    struct Industries {
        asked: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl IndustrySource for Industries {
        fn name(&self) -> &'static str {
            "scripted"
        }

        async fn nodes(&self) -> NodesOutcome {
            let mut asked = self.asked.lock().unwrap();
            asked.push("tree".into());
            if asked.len() == 1 {
                return NodesOutcome::Anomaly {
                    kind: AnomalyKind::Timeout,
                    http_status: 0,
                    detail: "slow".into(),
                };
            }
            let node = |id: &str, name: &str| IndustryNode {
                id: id.into(),
                name: name.into(),
            };
            NodesOutcome::Nodes {
                nodes: vec![node("n1", "银行·股份制银行"), node("n2", "综合")],
                elapsed_ms: 1,
            }
        }

        async fn page(&self, node: &IndustryNode, page: u32) -> PageOutcome {
            self.asked.lock().unwrap().push(format!("{}:{page}", node.id));
            let rows = match (node.id.as_str(), page) {
                ("n1", 1) => rows("600", 100),
                ("n1", _) => rows("601", 2),
                // One code again, and one that is no share's.
                _ => [rows("601", 1), rows("sh6", 1)].concat(),
            };
            PageOutcome::Rows {
                rows,
                total: None,
                http_status: 200,
                elapsed_ms: 1,
            }
        }
    }

    #[tokio::test]
    async fn every_code_gets_the_industry_it_is_listed_in() {
        let src = Industries {
            asked: Mutex::new(Vec::new()),
        };
        let r = rec();
        let found = collect_industries(&src, &mut breaker(), &pacer(), &r).await.unwrap();
        assert_eq!(found.len(), 102);
        assert_eq!(found["600099"], "银行·股份制银行");
        assert_eq!(found["601001"], "银行·股份制银行");
        assert_eq!(found["601000"], "综合", "the later one");
        assert_eq!(*src.asked.lock().unwrap(), ["tree", "tree", "n1:1", "n1:2", "n2:1"]);
        assert_eq!(
            r.metrics
                .instrument_requests
                .get(&[("source", "scripted"), ("outcome", "ok")]),
            4
        );
        // A breaker that is open asks nothing.
        let mut open = breaker();
        let _ = open.anomaly(AnomalyKind::Blocked(456), "blocked", 1_794_441_600_000_000);
        assert!(matches!(
            collect_industries(&src, &mut open, &pacer(), &r).await,
            Err(CollectError::Tripped(_))
        ));
        assert_eq!(src.asked.lock().unwrap().len(), 5);
    }

    #[tokio::test(start_paused = true)]
    async fn requests_keep_their_pace() {
        let p = Pacer::new(1_000, 20, Arc::new(|| -1.0));
        let t0 = Instant::now();
        p.wait().await;
        assert_eq!(t0.elapsed(), Duration::ZERO, "the first request goes at once");
        p.wait().await;
        assert_eq!(t0.elapsed(), Duration::from_millis(800), "1 s less 20 %");
        let q = Pacer::new(1_000, 20, Arc::new(|| 1.0));
        q.wait().await;
        q.wait().await;
        assert_eq!(t0.elapsed(), Duration::from_millis(800 + 1_200));
    }
}
