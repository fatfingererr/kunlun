//! Data queries (`0x11 DataQuery`): K23 from the gateway and kunlun-position and K12 from
//! kunlun-system, on the `[ingest]` listener but answered apart from the log intake, so a slow query
//! never holds up log, audit, or position records.
//!
//! ```text
//! gateway ── RedundantChannel "gateway_data" ── [0x11][JSON DataQuery] ──► [ingest] listener
//! position ─ RedundantChannel "position_bars" (cna_bars) ──────────────────┤
//! system ─── RedundantChannel "system_store" (cna_instrument_*, position_fund_days, system_*) ┘
//!                                                          │ intake worker: hands 0x11 over, never waits
//!                                                          ▼
//!   QueryService::submit ─► task per query: allow-list → decode → a turn (≤ [query] max_concurrent
//!                           running) → the query (≤ [query] timeout_ms from arrival, waiting included)
//!                                                          │ cna_bars ─► BarStore (none | mysql_cross_db | sqlite_file)
//!                                                          │ cna_instrument_days, cna_instruments ─► InstrumentStore (the same sources)
//!                                                          │ cna_fills ─► FillStore (this service's own database)
//!                                                          │ position_fund_days ─► FundDaysStore (this service's own database)
//!                                                          ▼
//!                         commit_with_reply(STATUS_OK, JSON BarsPage | InstrumentDays | InstrumentsPage | FillsPage | FundDaysPage)
//! ```
//!
//! | Payload | Reply |
//! |---|---|
//! | from a source outside `[ingest] allowed_peers` | `STATUS_ERR` "peer not allowed" (no dead-letter record) |
//! | `[query] enabled = false` | `STATUS_ERR` |
//! | not a data query (bad JSON, unknown kind) | `STATUS_ERR` with the reason |
//! | `cna_bars` | `STATUS_OK` with a [`BarsPage`]: `ok` (bars, or none in the range), `unknown_symbol`, `unsupported_period`, `invalid_range`, or `unavailable` (no bar store, store down or too old, over the time limit, too many queries waiting) |
//! | `cna_instrument_days` | `STATUS_OK` with [`InstrumentDays`]: `ok` (the stored days, newest first) or `unavailable` (as for bars, with the instrument store) |
//! | `cna_instruments` | `STATUS_OK` with an [`InstrumentsPage`]: `ok`, `not_found` (no ready day matches), `changed` (the day has another revision than the asked one), `invalid` (a malformed cursor or day), or `unavailable` |
//! | `cna_fills` | `STATUS_OK` with a [`FillsPage`]: `ok` (the account's fills in the symbol, or none in the range), `invalid` (not an A-share code, a malformed range or cursor), or `unavailable` (database down, over the time limit, too many queries waiting) |
//! | `position_fund_days` | `STATUS_OK` with a [`FundDaysPage`]: `ok` (the ended days of the fund, or of its account with `full_account`, in the range, or none), `invalid` (a malformed fund code, market, day, range or cursor, or an account outside the fund), or `unavailable` (database down, over the time limit, too many queries waiting) |
//! | a `system_*` kind (reads of the system store, from kunlun-system) | forwarded to [`crate::system_store`], which checks `[system_store] allowed_peers` and answers; with the system store disabled, `STATUS_ERR` "data query kind … is not served: …" |
//!
//! The gateway (K23) and kunlun-system (K12, for `instrument.days` and `instrument.list`) both
//! send the instrument master kinds; kunlun-position (K23) sends `cna_bars` only, for the daily
//! price ranges of its drawdowns. Only the gateway sends `cna_fills`, with the account the
//! client's connection logged in as. kunlun-system sends `position_fund_days` (K12, for
//! `pnl.fund_days` and `pnl.account_days`), read from this service's own database like
//! `cna_fills` and so served whatever the system store's mode. A query holds no state between
//! pages: the client asks for the next page with the cursor of the last one (see
//! [`kunlun_common::data_query`]).
//!
//! | Module | Responsibility |
//! |---|---|
//! | this module | [`QueryService`]: allow-list, decoding, turns, time limit, replies, counters |
//! | [`bars`] | [`BarStore`]: where bar queries read, its schema check, and the keyset page |
//! | [`instruments`] | [`InstrumentStore`]: where the instrument master is read, its schema check, the days and the keyset page |
//! | [`fills`] | [`FillStore`]: the keyset page of the fill history in this service's database |
//! | [`position_days`] | [`FundDaysStore`]: the keyset page of the ended days of a fund or of one account in this service's database, days without a day summary completed |

pub mod bars;
pub mod fills;
pub mod instruments;
pub mod position_days;

use std::future::Future;
use std::net::IpAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use kunlun_common::data_query::fills::{FillsPage, FillsQuery, FillsResult};
use kunlun_common::data_query::instrument::{
    InstrumentDays, InstrumentDaysQuery, InstrumentsPage, InstrumentsQuery, InstrumentsResult,
};
use kunlun_common::data_query::position::{FundDaysPage, FundDaysQuery, FundDaysResult};
use kunlun_common::data_query::{BarsPage, BarsQuery, BarsResult, DataQuery, DataQueryError};
use kunlun_common::redundant_tcp_server::InboundPayload;
use kunlun_common::uds_mux_protocol::{STATUS_ERR, STATUS_OK};
use tokio::sync::Semaphore;
use tokio::time::Instant;
use tracing::{debug, info, warn};

pub use bars::BarStore;
pub use fills::FillStore;
pub use instruments::InstrumentStore;
pub use position_days::FundDaysStore;

use crate::config::DataConfig;
use crate::log::intake::peer_allowed;
use crate::metrics::{DataMetrics, InstrumentQueryKind, QueryRefusal};

/// Detail of a query answered as unavailable because too many are waiting.
const BUSY_TEXT: &str = "too many data queries are waiting";
use crate::system_store::SystemStore;

/// Queries running or waiting at once beyond which a new one is answered as unavailable at once.
pub const MAX_PENDING_QUERIES: usize = 256;

/// Reply text of a query from a source outside `[ingest] allowed_peers`.
pub const PEER_NOT_ALLOWED_TEXT: &str = "peer not allowed";
/// Reply text of a query while `[query] enabled = false`.
pub const DISABLED_TEXT: &str = "data queries are disabled ([query] enabled = false)";

/// Settings of [`QueryService`], taken from `data.toml`.
#[derive(Debug, Clone)]
pub struct QuerySettings {
    /// `[query] enabled`
    pub enabled: bool,
    /// `[ingest] allowed_peers`
    pub allowed_peers: Vec<IpAddr>,
    /// `[query] max_concurrent`
    pub max_concurrent: usize,
    /// `[query] timeout_ms`
    pub timeout: Duration,
}

impl QuerySettings {
    /// Settings for `cfg`.
    pub fn from_config(cfg: &DataConfig) -> Self {
        Self {
            enabled: cfg.query.enabled,
            allowed_peers: cfg.ingest.allowed_peers.clone(),
            max_concurrent: cfg.query.max_concurrent.max(1),
            timeout: Duration::from_millis(cfg.query.timeout_ms.max(1)),
        }
    }
}

/// Answers data queries, each in its own task.
pub struct QueryService {
    settings: QuerySettings,
    turns: Arc<Semaphore>,
    pending: AtomicUsize,
    bars: Arc<BarStore>,
    instruments: Arc<InstrumentStore>,
    fills: Option<Arc<FillStore>>,
    fund_days: Option<Arc<FundDaysStore>>,
    system: Option<SystemStore>,
    metrics: Arc<DataMetrics>,
}

impl std::fmt::Debug for QueryService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("QueryService")
            .field("settings", &self.settings)
            .field("pending", &self.pending())
            .finish_non_exhaustive()
    }
}

/// Description of a result a query was refused with before reaching the store.
fn check_detail(q: &BarsQuery, result: BarsResult) -> String {
    match result {
        BarsResult::UnknownSymbol => format!("{:?} of market {} is not an A-share symbol", q.symbol, q.market),
        BarsResult::UnsupportedPeriod => format!("no {}-second bars exist; only 300-second bars do", q.period_s),
        BarsResult::InvalidRange => "from and to must be UTC microseconds on whole minutes with from <= to, and the cursor 0 or inside the range".into(),
        other => other.as_str().to_string(),
    }
}

impl QueryService {
    /// Service answering bar queries from `bars`, the instrument master kinds from `instruments`,
    /// fill queries from `fills` and fund days queries from `fund_days` (without them they are
    /// `unavailable`), and forwarding the `system_*` kinds to `system`.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        settings: QuerySettings,
        bars: Arc<BarStore>,
        instruments: Arc<InstrumentStore>,
        fills: Option<Arc<FillStore>>,
        fund_days: Option<Arc<FundDaysStore>>,
        system: Option<SystemStore>,
        metrics: Arc<DataMetrics>,
    ) -> Arc<Self> {
        info!(
            "data.query: started enabled={} max_concurrent={} timeout_ms={} bars.source={} instruments.source={} peers={:?}",
            settings.enabled,
            settings.max_concurrent,
            settings.timeout.as_millis(),
            bars.source().as_str(),
            instruments.source().as_str(),
            settings.allowed_peers
        );
        let turns = Arc::new(Semaphore::new(settings.max_concurrent));
        Arc::new(Self {
            settings,
            turns,
            pending: AtomicUsize::new(0),
            bars,
            instruments,
            fills,
            fund_days,
            system,
            metrics,
        })
    }

    /// The bar store.
    pub fn bars(&self) -> &Arc<BarStore> {
        &self.bars
    }

    /// The instrument store.
    pub fn instruments(&self) -> &Arc<InstrumentStore> {
        &self.instruments
    }

    /// Queries running or waiting now.
    pub fn pending(&self) -> usize {
        self.pending.load(Ordering::Relaxed)
    }

    /// Take one `0x11` payload: it is answered (and acknowledged) by a task of its own, so this
    /// never waits.
    pub fn submit(self: &Arc<Self>, inbound: InboundPayload) {
        let svc = self.clone();
        let pending = self.pending.fetch_add(1, Ordering::Relaxed) + 1;
        tokio::spawn(async move {
            let started = Instant::now();
            let decoded = DataQuery::decode(&inbound.payload);
            if let (Ok(q), Some(store)) = (&decoded, svc.system.as_ref().filter(|s| s.is_enabled())) {
                if q.is_system() {
                    svc.pending.fetch_sub(1, Ordering::Relaxed);
                    store.submit_query(inbound, q.clone());
                    return;
                }
            }
            let (status, reply) = svc
                .answer(&inbound, decoded, started, pending > MAX_PENDING_QUERIES)
                .await;
            svc.pending.fetch_sub(1, Ordering::Relaxed);
            if let Err(e) = inbound.committer.commit_with_reply(inbound.seq, status, &reply).await {
                debug!(
                    "data.query: reply.failed peer=\"{}\" seq={} err=\"{e}\"",
                    inbound.peer_addr, inbound.seq
                );
            }
        });
    }

    /// The reply status and bytes for one payload, decoded as `decoded`.
    async fn answer(
        &self,
        inbound: &InboundPayload,
        decoded: Result<DataQuery, DataQueryError>,
        started: Instant,
        busy: bool,
    ) -> (u8, Vec<u8>) {
        let peer = inbound.peer_addr;
        if !peer_allowed(&self.settings.allowed_peers, peer.ip()) {
            self.metrics.query.refused(QueryRefusal::PeerNotAllowed);
            warn!("data.query: peer.not_allowed peer=\"{peer}\" seq={}", inbound.seq);
            return (STATUS_ERR, PEER_NOT_ALLOWED_TEXT.as_bytes().to_vec());
        }
        if !self.settings.enabled {
            self.metrics.query.refused(QueryRefusal::Disabled);
            return (STATUS_ERR, DISABLED_TEXT.as_bytes().to_vec());
        }
        let query = match decoded {
            Ok(q) => q,
            Err(e) => {
                self.metrics.query.refused(QueryRefusal::Malformed);
                warn!("data.query: malformed peer=\"{peer}\" seq={} err=\"{e}\"", inbound.seq);
                return (STATUS_ERR, e.to_string().into_bytes());
            }
        };
        let deadline = started + self.settings.timeout;
        let encoded = match query {
            DataQuery::CnaBars(q) => {
                let page = if busy {
                    BarsPage::empty(q.request_id, BarsResult::Unavailable, q.cursor_us, BUSY_TEXT)
                } else {
                    self.cna_bars(&q, deadline).await
                };
                let elapsed = started.elapsed();
                self.metrics.query.answered(page.result, elapsed);
                debug!(
                    "data.query: cna_bars peer=\"{peer}\" request_id={} sym={} from_us={} to_us={} cursor_us={} result={} bars={} has_more={} e.ms={}",
                    q.request_id,
                    q.symbol,
                    q.from_us,
                    q.to_us,
                    q.cursor_us,
                    page.result.as_str(),
                    page.bars.len(),
                    page.has_more,
                    elapsed.as_millis()
                );
                page.encode()
            }
            DataQuery::CnaInstrumentDays(q) => {
                let answer = if busy {
                    InstrumentDays::empty(q.request_id, InstrumentsResult::Unavailable, BUSY_TEXT)
                } else {
                    self.cna_instrument_days(&q, deadline).await
                };
                let elapsed = started.elapsed();
                self.metrics
                    .query
                    .answered_instruments(InstrumentQueryKind::Days, answer.result, elapsed);
                debug!(
                    "data.query: cna_instrument_days peer=\"{peer}\" request_id={} result={} days={} latest_day={} e.ms={}",
                    q.request_id,
                    answer.result.as_str(),
                    answer.days.len(),
                    answer.latest_day,
                    elapsed.as_millis()
                );
                answer.encode()
            }
            DataQuery::CnaInstruments(q) => {
                let page = if busy {
                    InstrumentsPage::empty(q.request_id, InstrumentsResult::Unavailable, None, &q.cursor, BUSY_TEXT)
                } else {
                    self.cna_instruments(&q, deadline).await
                };
                let elapsed = started.elapsed();
                self.metrics
                    .query
                    .answered_instruments(InstrumentQueryKind::Page, page.result, elapsed);
                debug!(
                    "data.query: cna_instruments peer=\"{peer}\" request_id={} day={} rev={} cursor={:?} result={} rows={} has_more={} e.ms={}",
                    q.request_id,
                    q.trading_day,
                    q.rev,
                    q.cursor,
                    page.result.as_str(),
                    page.rows.len(),
                    page.has_more,
                    elapsed.as_millis()
                );
                page.encode()
            }
            DataQuery::CnaFills(q) => {
                let page = if busy {
                    FillsPage::empty(q.request_id, FillsResult::Unavailable, &q.cursor, BUSY_TEXT)
                } else {
                    self.cna_fills(&q, deadline).await
                };
                let elapsed = started.elapsed();
                self.metrics.query.answered_fills(page.result, elapsed);
                debug!(
                    "data.query: cna_fills peer=\"{peer}\" request_id={} acct={} sym={} from_us={} to_us={} cursor={:?} result={} fills={} has_more={} e.ms={}",
                    q.request_id,
                    q.full_account,
                    q.symbol,
                    q.from_us,
                    q.to_us,
                    q.cursor,
                    page.result.as_str(),
                    page.rows.len(),
                    page.has_more,
                    elapsed.as_millis()
                );
                page.encode()
            }
            DataQuery::PositionFundDays(q) => {
                let page = if busy {
                    FundDaysPage::empty(&q, FundDaysResult::Unavailable, BUSY_TEXT)
                } else {
                    self.position_fund_days(&q, deadline).await
                };
                let elapsed = started.elapsed();
                self.metrics.query.answered_fund_days(page.result, elapsed);
                debug!(
                    "data.query: position_fund_days peer=\"{peer}\" request_id={} fund={} account={} market={} ccy={} from={} to={} cursor={} result={} days={} has_more={} e.ms={}",
                    q.request_id,
                    q.fund,
                    q.full_account.map_or_else(|| "-".to_string(), |a| a.to_string()),
                    q.market,
                    q.ccy,
                    q.from_day,
                    q.to_day,
                    q.cursor_day,
                    page.result.as_str(),
                    page.days.len(),
                    page.has_more,
                    elapsed.as_millis()
                );
                page.encode()
            }
            other => {
                self.metrics.query.refused(QueryRefusal::Malformed);
                warn!(
                    "data.query: kind.not_served peer=\"{peer}\" seq={} kind={}",
                    inbound.seq,
                    other.kind_name()
                );
                return (
                    STATUS_ERR,
                    format!(
                        "data query kind {} is not served: {}",
                        other.kind_name(),
                        crate::system_store::DISABLED_TEXT
                    )
                    .into_bytes(),
                );
            }
        };
        match encoded {
            Ok(bytes) => (STATUS_OK, bytes),
            Err(e) => (STATUS_ERR, format!("cannot encode the answer: {e}").into_bytes()),
        }
    }

    /// Runs `work` in a turn, by `deadline`; `Err` names why it did not run to its end.
    async fn in_turn<T>(&self, deadline: Instant, work: impl Future<Output = T>) -> Result<T, &'static str> {
        self.metrics.query.wait_begin();
        let turn = tokio::time::timeout_at(deadline, self.turns.clone().acquire_owned()).await;
        self.metrics.query.wait_end();
        let Ok(Ok(_turn)) = turn else {
            return Err("the query timed out waiting for a turn");
        };
        self.metrics.query.run_begin();
        let out = tokio::time::timeout_at(deadline, work).await;
        self.metrics.query.run_end();
        out.map_err(|_| "the query timed out")
    }

    /// One page of bars, answered by `deadline`: the query's own checks, a turn, then the store.
    pub async fn cna_bars(&self, q: &BarsQuery, deadline: Instant) -> BarsPage {
        if let Err(result) = q.check() {
            return BarsPage::empty(q.request_id, result, q.cursor_us, check_detail(q, result));
        }
        match self.in_turn(deadline, self.bars.page(q)).await {
            Ok(page) => page,
            Err(why) => BarsPage::empty(q.request_id, BarsResult::Unavailable, q.cursor_us, why),
        }
    }

    /// The days of the instrument master, answered by `deadline`: a turn, then the store.
    pub async fn cna_instrument_days(&self, q: &InstrumentDaysQuery, deadline: Instant) -> InstrumentDays {
        match self.in_turn(deadline, self.instruments.days(q)).await {
            Ok(answer) => answer,
            Err(why) => InstrumentDays::empty(q.request_id, InstrumentsResult::Unavailable, why),
        }
    }

    /// One page of the fill history, answered by `deadline`: the query's own checks, a turn, then
    /// the store.
    pub async fn cna_fills(&self, q: &FillsQuery, deadline: Instant) -> FillsPage {
        if let Err(result) = q.check() {
            return FillsPage::empty(q.request_id, result, &q.cursor, "the symbol must be an A-share code, 0 <= from_us < to_us, and the cursor empty or a fill inside the range");
        }
        let Some(fills) = &self.fills else {
            return FillsPage::empty(
                q.request_id,
                FillsResult::Unavailable,
                &q.cursor,
                "this service reads no fills",
            );
        };
        match self.in_turn(deadline, fills.page(q)).await {
            Ok(page) => page,
            Err(why) => FillsPage::empty(q.request_id, FillsResult::Unavailable, &q.cursor, why),
        }
    }

    /// One page of the ended days of a fund or of one account of it, answered by `deadline`: the
    /// query's own checks, a turn, then the store.
    pub async fn position_fund_days(&self, q: &FundDaysQuery, deadline: Instant) -> FundDaysPage {
        if let Err(result) = q.check() {
            return FundDaysPage::empty(
                q,
                result,
                "the fund must be a fund code, the account (when given) one of the fund's, the market 1 or 2, from_day <= to_day both YYYYMMDD dates, and the cursor 0 or a day inside the range"
            );
        }
        let Some(store) = &self.fund_days else {
            return FundDaysPage::empty(q, FundDaysResult::Unavailable, "this service reads no fund days");
        };
        match self.in_turn(deadline, store.page(q)).await {
            Ok(page) => page,
            Err(why) => FundDaysPage::empty(q, FundDaysResult::Unavailable, why),
        }
    }

    /// One page of the instrument master, answered by `deadline`: the query's own checks, a turn,
    /// then the store.
    pub async fn cna_instruments(&self, q: &InstrumentsQuery, deadline: Instant) -> InstrumentsPage {
        if let Err(result) = q.check() {
            return InstrumentsPage::empty(
                q.request_id,
                result,
                None,
                "",
                "the cursor must be empty or a symbol, and the day 0 or a YYYYMMDD date",
            );
        }
        match self.in_turn(deadline, self.instruments.page(q)).await {
            Ok(page) => page,
            Err(why) => InstrumentsPage::empty(q.request_id, InstrumentsResult::Unavailable, None, &q.cursor, why),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refused_queries_say_why() {
        let q = BarsQuery {
            request_id: 1,
            market: 1,
            symbol: "EURUSD".into(),
            period_s: 60,
            from_us: 0,
            to_us: 0,
            cursor_us: 0,
            limit: 0,
            include_forming: false,
        };
        assert!(check_detail(&q, BarsResult::UnknownSymbol).contains("\"EURUSD\" of market 1"));
        assert!(check_detail(&q, BarsResult::UnsupportedPeriod).starts_with("no 60-second bars"));
        assert!(check_detail(&q, BarsResult::InvalidRange).contains("whole minutes"));
    }
}
