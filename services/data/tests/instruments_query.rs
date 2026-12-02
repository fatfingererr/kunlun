//! Instrument master queries (`0x11`, `cna_instrument_days` and `cna_instruments`) end to end: a
//! test client sends `[0x11][JSON DataQuery]` over a `gateway_data` `RedundantChannel`, as the
//! gateway (K23) and kunlun-system (K12) do, to a running service whose `[instruments] source =
//! "sqlite_file"` points at a store laid out like kunlun-quote's (`quote_instrument_day` and
//! `quote_cna_instrument` from kunlun-quote's own migration file, versions in `_quote_migrations`).
//!
//! - The days, newest first, with the newest day's state.
//! - Keyset pages of the newest ready day or of a day asked for: limits, the exclusive cursor,
//!   `has_more` from the extra row, the byte budget of a client page.
//! - `changed` when the day got another revision between two pages, `not_found` without a ready
//!   day, `invalid` for a malformed cursor or day.
//! - Unavailable stores (none, missing file, a schema without the instrument tables) and their
//!   recovery.

mod client;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use client::{free_addr, http_get, metric, wait_ready};
use kunlun_common::data_query::instrument::{
    InstrumentDays, InstrumentDaysQuery, InstrumentsPage, InstrumentsQuery, InstrumentsResult,
    INSTRUMENTS_MAX_PAGE_BYTES,
};
use kunlun_common::data_query::DataQuery;
use kunlun_common::instrument::{DayStatus, Flags, InstrumentPhase, InstrumentRow};
use kunlun_common::redundant_channel::{run_reconnect_loop, AckModel, RedundantChannel, RedundantConfig};
use kunlun_common::transport_tcp::TcpTransport;
use kunlun_common::uds_mux_protocol::{ChannelId, SHARD_ID_NONE};
use kunlun_data::app::{self, DataError, ShutdownReport};
use kunlun_data::config::{BarsSource, DataConfig, DbBackend};
use kunlun_data::db::SqliteLocation;
use kunlun_data::metrics::DataMetrics;
use kunlun_data::query::InstrumentStore;
use sqlx::{AnyConnection, AssertSqlSafe, Connection};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

/// kunlun-quote's instrument tables, exactly as its SQLite migration creates them.
const QUOTE_INSTRUMENT_TABLES: &str = include_str!("../../quote/migrations/sqlite/0004_quote_instrument.sql");
/// sqlx's migration bookkeeping table under kunlun-quote's name.
const QUOTE_MIGRATIONS: &str = "CREATE TABLE IF NOT EXISTS _quote_migrations (version BIGINT PRIMARY KEY, description TEXT NOT NULL, installed_on TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP, success BOOLEAN NOT NULL, checksum BLOB NOT NULL, execution_time BIGINT NOT NULL)";

/// 2026-11-12 08:00 Shanghai.
const PUBLISHED: i64 = 1_794_441_600_000_000;

/// One stored header.
struct Day {
    day: u32,
    status: DayStatus,
    rev: u32,
    phase: Option<InstrumentPhase>,
    rows: u32,
}

/// A row of the A-share master: code, name, board, base price (`None` for a share not listed
/// yet), limits (`None` without limits).
fn row(symbol: &str, name: &str, board: u8, base: Option<i64>, limits: Option<(i64, i64, u8)>) -> InstrumentRow {
    let exchange = if matches!(board, 1 | 2) { 1 } else { 2 };
    let (min_qty, qty_step) = if board == 2 { (200, 1) } else { (100, 100) };
    InstrumentRow {
        symbol: symbol.into(),
        exchange,
        board,
        name: name.into(),
        status: if base.is_some() { 1 } else { 3 },
        flags: if limits.is_none() && base.is_some() {
            Flags::NEW_LISTING.with(Flags::NO_LIMIT)
        } else {
            Flags::NONE
        },
        prev_close_m: base,
        limit_up_m: limits.map(|l| l.0),
        limit_down_m: limits.map(|l| l.1),
        limit_source: 2,
        limit_pct: limits.map(|l| l.2),
        min_qty,
        qty_step,
        list_date: Some(19_910_403),
        total_shares: Some(19_405_918_198),
        float_shares: Some(19_405_684_991),
        industry: Some("银行Ⅱ".into()),
    }
}

/// Twelve shares of the four boards, in code order.
fn master() -> Vec<InstrumentRow> {
    vec![
        row("000001", "平安银行", 3, Some(1171), Some((1288, 1054, 10))),
        row("000002", "万  科Ａ", 3, Some(712), Some((783, 641, 10))),
        row("000010", "*ST美丽", 3, Some(112), Some((123, 101, 10))),
        row("001381", "东方证券", 3, Some(4142), Some((4556, 3728, 10))),
        row("300750", "宁德时代", 4, Some(24666), Some((29599, 19733, 20))),
        row("301660", "粤芯半导-U", 4, Some(2210), Some((2652, 1768, 20))),
        row("600000", "浦发银行", 1, Some(1017), Some((1119, 915, 10))),
        row("600519", "贵州茅台", 1, Some(170_000), Some((187_000, 153_000, 10))),
        row("688777", "XD中控技", 2, Some(7254), Some((8705, 5803, 20))),
        row("688827", "C钶锐", 2, Some(10810), None),
        row("688981", "中芯国际", 2, Some(10931), Some((13117, 8745, 20))),
        row("689009", "九号公司-WD", 2, None, None),
    ]
}

/// Create kunlun-quote's tables in a new SQLite file at `path`, record schema versions
/// `1..=version`, and store `days` with the rows of the ready ones (`rows` taken from `master`).
async fn quote_store(path: &Path, version: i64, days: &[Day]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let url = kunlun_db::sqlite_url(&SqliteLocation::File(path.to_path_buf()), true);
    sqlx::any::install_default_drivers();
    let mut c = AnyConnection::connect(&url).await.unwrap();
    sqlx::raw_sql("PRAGMA journal_mode = wal")
        .execute(&mut c)
        .await
        .unwrap();
    sqlx::raw_sql(QUOTE_MIGRATIONS).execute(&mut c).await.unwrap();
    if version >= 4 {
        sqlx::raw_sql(QUOTE_INSTRUMENT_TABLES).execute(&mut c).await.unwrap();
    }
    for v in 1..=version {
        sqlx::query("INSERT INTO _quote_migrations (version, description, success, checksum, execution_time) VALUES (?, 'quote', TRUE, x'00', 1)")
            .bind(v)
            .execute(&mut c).await
            .unwrap();
    }
    for d in days {
        put_day(&mut c, d, &master()).await;
    }
    c.close().await.unwrap();
}

async fn connect(path: &Path) -> AnyConnection {
    AnyConnection::connect(&kunlun_db::sqlite_url(&SqliteLocation::File(path.to_path_buf()), false))
        .await
        .unwrap()
}

/// Store the header `d` and, for a ready day, its first `d.rows` rows of `rows` under its
/// revision, replacing what the day had (as kunlun-quote's publication does, in one transaction).
async fn put_day(c: &mut AnyConnection, d: &Day, rows: &[InstrumentRow]) {
    let mut tx = c.begin().await.unwrap();
    sqlx::query("DELETE FROM quote_cna_instrument WHERE trading_day = ?")
        .bind(i64::from(d.day))
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("DELETE FROM quote_instrument_day WHERE market = 2 AND trading_day = ?")
        .bind(i64::from(d.day))
        .execute(&mut *tx)
        .await
        .unwrap();
    let ready = d.status == DayStatus::Ready;
    sqlx::query(
        "INSERT INTO quote_instrument_day (market, trading_day, status, rev, phase, row_count, board_counts, digest, source, limit_computed, mismatch_count, name_outside_gb2312, attempts, last_error, started_us, published_us, updated_us) VALUES (2, ?, ?, ?, ?, ?, ?, ?, ?, 0, 0, 0, 1, NULL, ?, ?, ?)"
    )
        .bind(i64::from(d.day))
        .bind(i64::from(d.status.as_u8()))
        .bind(i64::from(d.rev))
        .bind(i64::from(d.phase.map_or(0, InstrumentPhase::as_u8)))
        .bind(i64::from(d.rows))
        .bind(if ready { r#"{"chinext":2,"sse_main":2,"star":4,"szse_main":4}"# } else { "{}" })
        .bind(ready.then_some("sha256:00"))
        .bind(ready.then_some("eastmoney"))
        .bind(PUBLISHED)
        .bind(ready.then_some(PUBLISHED))
        .bind(PUBLISHED)
        .execute(&mut *tx).await
        .unwrap();
    if ready {
        for r in rows.iter().take(d.rows as usize) {
            sqlx::query(
                "INSERT INTO quote_cna_instrument (trading_day, symbol, rev, exchange, board, name, status, flags, px_scale, prev_close_m, limit_up_m, limit_down_m, limit_source, limit_pct, min_qty, qty_step, list_date, total_shares, float_shares, industry, source, updated_us) VALUES (?, ?, ?, ?, ?, ?, ?, ?, 2, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'eastmoney', ?)"
            )
                .bind(i64::from(d.day))
                .bind(r.symbol.as_str())
                .bind(i64::from(d.rev))
                .bind(i64::from(r.exchange))
                .bind(i64::from(r.board))
                .bind(r.name.as_str())
                .bind(i64::from(r.status))
                .bind(i64::from(r.flags.bits()))
                .bind(r.prev_close_m)
                .bind(r.limit_up_m)
                .bind(r.limit_down_m)
                .bind(i64::from(r.limit_source))
                .bind(r.limit_pct.map(i64::from))
                .bind(i64::from(r.min_qty))
                .bind(i64::from(r.qty_step))
                .bind(r.list_date.map(i64::from))
                .bind(r.total_shares)
                .bind(r.float_shares)
                .bind(r.industry.as_deref())
                .bind(PUBLISHED)
                .execute(&mut *tx).await
                .unwrap();
        }
    }
    tx.commit().await.unwrap();
}

/// Tuesday and Wednesday ready (the Wednesday confirmed in revision 2), Thursday still pending.
fn three_days() -> Vec<Day> {
    vec![
        Day {
            day: 20261110,
            status: DayStatus::Ready,
            rev: 1,
            phase: Some(InstrumentPhase::Preopen),
            rows: 10,
        },
        Day {
            day: 20261111,
            status: DayStatus::Ready,
            rev: 2,
            phase: Some(InstrumentPhase::Confirmed),
            rows: 12,
        },
        Day {
            day: 20261112,
            status: DayStatus::Pending,
            rev: 0,
            phase: None,
            rows: 0,
        },
    ]
}

fn config(dir: &Path, source: BarsSource, quote_file: PathBuf) -> DataConfig {
    let mut cfg = DataConfig::default();
    cfg.data.data_dir = dir.join("data");
    cfg.data.metrics_interval_ms = 0;
    cfg.database.backend = DbBackend::Sqlite;
    cfg.database.sqlite_path = dir.join("db").join("kunlun.sqlite3");
    cfg.database.health_check_interval_ms = 50;
    cfg.ingest.bind = free_addr();
    cfg.ingest.allowed_peers = vec!["127.0.0.1".parse().unwrap()];
    cfg.admin.bind = free_addr();
    cfg.writer.flush_interval_ms = 10;
    cfg.shutdown.grace_ms = 2_000;
    cfg.instruments.source = source;
    cfg.instruments.sqlite_path = quote_file;
    cfg
}

struct Service {
    stop: oneshot::Sender<()>,
    handle: JoinHandle<Result<ShutdownReport, DataError>>,
    ingest: String,
    admin: String,
}

async fn start(cfg: DataConfig) -> Service {
    let (stop, rx) = oneshot::channel::<()>();
    let (ingest, admin) = (cfg.ingest.bind.clone(), cfg.admin.bind.clone());
    let handle = tokio::spawn(app::run(cfg, async move {
        let _ = rx.await;
    }));
    wait_ready(&admin, Duration::from_secs(15)).await;
    Service {
        stop,
        handle,
        ingest,
        admin,
    }
}

impl Service {
    async fn stop(self) {
        self.stop.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(10), self.handle)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }

    async fn metrics(&self) -> String {
        http_get(&self.admin, "/metrics").await.unwrap().1
    }
}

/// The gateway's (or kunlun-system's) side: a `gateway_data` channel with one slot.
async fn query_channel(addr: &str) -> Arc<RedundantChannel<TcpTransport>> {
    let cfg = RedundantConfig {
        channel_label: "gateway_data".into(),
        slot_count: 1,
        ack_model: AckModel::Cumulative,
        client_role: "gateway ".into(),
        shard_id: SHARD_ID_NONE,
        reconnect_backoff_initial_us: 20_000,
        reconnect_backoff_max_us: 200_000,
        ..RedundantConfig::default()
    };
    let ch = RedundantChannel::new(
        ChannelId::new_v4(),
        Arc::new(TcpTransport::new(addr.to_string())),
        cfg,
        None,
        None,
    );
    tokio::spawn(run_reconnect_loop(ch.clone(), 0));
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while !ch.any_slot_up().await {
        assert!(tokio::time::Instant::now() < deadline, "could not connect to {addr}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    ch
}

fn query(trading_day: u32, rev: u32, cursor: &str, limit: u32) -> InstrumentsQuery {
    InstrumentsQuery {
        request_id: 1,
        trading_day,
        rev,
        cursor: cursor.into(),
        limit,
        max_bytes: 0,
    }
}

async fn request(ch: &Arc<RedundantChannel<TcpTransport>>, q: DataQuery) -> Result<Bytes, String> {
    ch.send_request(Bytes::from(q.encode().unwrap()), Duration::from_secs(10))
        .await
        .map_err(|e| e.to_string())
}

async fn ask_days(ch: &Arc<RedundantChannel<TcpTransport>>) -> InstrumentDays {
    let reply = request(ch, DataQuery::CnaInstrumentDays(InstrumentDaysQuery { request_id: 41 }))
        .await
        .unwrap();
    let days = InstrumentDays::decode(&reply).unwrap();
    assert_eq!(days.request_id, 41, "the answer echoes its query");
    days
}

async fn ask(ch: &Arc<RedundantChannel<TcpTransport>>, q: &InstrumentsQuery) -> InstrumentsPage {
    let reply = request(ch, DataQuery::CnaInstruments(q.clone())).await.unwrap();
    let page = InstrumentsPage::decode(&reply).unwrap();
    assert_eq!(page.request_id, q.request_id, "the page answers its query");
    page
}

/// Every page of `q` from its cursor on, the revision of the first page held for the rest.
async fn all_pages(ch: &Arc<RedundantChannel<TcpTransport>>, q: &InstrumentsQuery) -> Vec<InstrumentsPage> {
    let mut q = q.clone();
    let mut pages = Vec::new();
    loop {
        q.request_id += 1;
        let page = ask(ch, &q).await;
        assert_eq!(page.result, InstrumentsResult::Ok, "{page:?}");
        q.cursor.clone_from(&page.next_cursor);
        q.rev = page.rev;
        q.trading_day = page.trading_day;
        let more = page.has_more;
        pages.push(page);
        if !more {
            return pages;
        }
        assert!(pages.len() < 100, "paging never ended");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn days_and_pages_follow_the_newest_ready_day() {
    let dir = tempfile::tempdir().unwrap();
    let quote = dir.path().join("quote").join("quote.sqlite3");
    quote_store(&quote, 4, &three_days()).await;
    let svc = start(config(dir.path(), BarsSource::SqliteFile, quote.clone())).await;
    let ch = query_channel(&svc.ingest).await;

    // The days, newest first: Thursday is still pending, Wednesday is the newest ready day.
    let days = ask_days(&ch).await;
    assert_eq!(days.result, InstrumentsResult::Ok);
    assert_eq!(
        (days.latest_day, days.latest_status),
        (20261112, Some(DayStatus::Pending))
    );
    assert_eq!(
        days.days
            .iter()
            .map(|d| (d.trading_day, d.status, d.rev))
            .collect::<Vec<_>>(),
        [
            (20261112, DayStatus::Pending, 0),
            (20261111, DayStatus::Ready, 2),
            (20261110, DayStatus::Ready, 1),
        ]
    );
    let wed = &days.days[1];
    assert_eq!(
        (wed.phase, wed.rows, wed.source.as_deref(), wed.published_us),
        (Some(InstrumentPhase::Confirmed), 12, Some("eastmoney"), Some(PUBLISHED))
    );
    assert_eq!(wed.board_counts.get("star"), Some(&4));
    assert_eq!(days.latest_ready().map(|d| d.trading_day), Some(20261111));

    // The newest ready day in pages of five: 5, 5, 2; the cursor is exclusive.
    let pages = all_pages(&ch, &query(0, 0, "", 5)).await;
    assert_eq!(pages.iter().map(|p| p.rows.len()).collect::<Vec<_>>(), [5, 5, 2]);
    let codes: Vec<String> = pages
        .iter()
        .flat_map(|p| p.rows.iter().map(|r| r.symbol.clone()))
        .collect();
    assert_eq!(
        codes,
        master().iter().map(|r| r.symbol.clone()).collect::<Vec<_>>(),
        "no row twice, none missed"
    );
    for p in &pages {
        assert_eq!(
            (p.trading_day, p.rev, p.phase, p.total, p.px_scale),
            (20261111, 2, Some(InstrumentPhase::Confirmed), 12, 2)
        );
        assert_eq!(
            (p.latest_day, p.latest_status, p.published_us),
            (20261112, Some(DayStatus::Pending), PUBLISHED)
        );
    }
    assert_eq!(pages[0].next_cursor, "300750");
    assert!(pages[0].has_more && pages[1].has_more && !pages[2].has_more);
    // Rows come back as stored: the full-width name, absent limits, a share not listed yet.
    let all: Vec<&InstrumentRow> = pages.iter().flat_map(|p| &p.rows).collect();
    assert_eq!(all[1], &master()[1]);
    assert_eq!(all[1].label(), "万  科Ａ (000002)");
    let c = all.iter().find(|r| r.symbol == "688827").unwrap();
    assert_eq!(
        (c.limit_up_m, c.limit_down_m, c.limit_pct, c.prev_close_m),
        (None, None, None, Some(10810))
    );
    let pending = all.iter().find(|r| r.symbol == "689009").unwrap();
    assert_eq!((pending.status, pending.prev_close_m), (3, None));
    // The rest is exactly one page: has_more is already false.
    let pages = all_pages(&ch, &query(0, 0, "", 6)).await;
    assert_eq!(
        pages.iter().map(|p| (p.rows.len(), p.has_more)).collect::<Vec<_>>(),
        [(6, true), (6, false)]
    );
    // Limit 0 is the default (all twelve); a day asked for by date pages its own revision.
    assert_eq!(ask(&ch, &query(0, 0, "", 0)).await.rows.len(), 12);
    let tue = ask(&ch, &query(20261110, 0, "", 0)).await;
    assert_eq!(
        (tue.result, tue.trading_day, tue.rev, tue.total, tue.rows.len()),
        (InstrumentsResult::Ok, 20261110, 1, 10, 10)
    );
    let tail = ask(&ch, &query(20261111, 2, "600519", 0)).await;
    assert_eq!(
        tail.rows.iter().map(|r| r.symbol.as_str()).collect::<Vec<_>>(),
        ["688777", "688827", "688981", "689009"]
    );

    // Days that are not ready, and malformed queries.
    for (q, result, detail) in [
        (
            query(20261112, 0, "", 0),
            InstrumentsResult::NotFound,
            "day 20261112 is pending",
        ),
        (
            query(20261101, 0, "", 0),
            InstrumentsResult::NotFound,
            "day 20261101 is not stored",
        ),
        (query(0, 0, "6005|9", 0), InstrumentsResult::Invalid, "cursor"),
        (query(20261340, 0, "", 0), InstrumentsResult::Invalid, "YYYYMMDD"),
    ] {
        let page = ask(&ch, &q).await;
        assert_eq!(
            (page.result, page.rows.len(), page.has_more),
            (result, 0, false),
            "{q:?}"
        );
        assert!(page.detail.contains(detail), "{q:?}: {}", page.detail);
    }
    let missing = ask(&ch, &query(20261112, 0, "", 0)).await;
    assert_eq!(
        (missing.latest_day, missing.latest_status),
        (20261112, Some(DayStatus::Pending)),
        "not_found still says how the newest day stands"
    );

    let text = svc.metrics().await;
    assert_eq!(
        metric(&text, "query_total{kind=\"cna_instrument_days\",result=\"ok\"}"),
        Some(1)
    );
    assert_eq!(
        metric(&text, "query_total{kind=\"cna_instruments\",result=\"not_found\"}"),
        Some(3)
    );
    assert_eq!(
        metric(&text, "query_total{kind=\"cna_instruments\",result=\"invalid\"}"),
        Some(2)
    );
    assert_eq!(metric(&text, "instruments_source_ok"), Some(1));
    let (_, ready) = http_get(&svc.admin, "/ready").await.unwrap();
    let ready: serde_json::Value = serde_json::from_str(&ready).unwrap();
    assert_eq!(
        ready["instruments"],
        serde_json::json!({ "source": "sqlite_file", "ok": true, "schema_version": 4, "reason": null })
    );
    assert_eq!(
        ready["bars"]["source"], "none",
        "the bar store is configured on its own"
    );
    svc.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_new_revision_between_pages_answers_changed() {
    let dir = tempfile::tempdir().unwrap();
    let quote = dir.path().join("quote.sqlite3");
    quote_store(&quote, 4, &three_days()).await;
    let svc = start(config(dir.path(), BarsSource::SqliteFile, quote.clone())).await;
    let ch = query_channel(&svc.ingest).await;
    let first = ask(&ch, &query(0, 0, "", 4)).await;
    assert_eq!(
        (first.trading_day, first.rev, first.next_cursor.as_str()),
        (20261111, 2, "001381")
    );

    // kunlun-quote publishes revision 3 of Wednesday (one share fewer) meanwhile.
    let mut c = connect(&quote).await;
    let mut rows = master();
    rows.remove(3);
    put_day(
        &mut c,
        &Day {
            day: 20261111,
            status: DayStatus::Ready,
            rev: 3,
            phase: Some(InstrumentPhase::Manual),
            rows: 11,
        },
        &rows,
    )
    .await;
    let next = ask(&ch, &query(20261111, first.rev, &first.next_cursor, 4)).await;
    assert_eq!(
        (next.result, next.rows.len(), next.has_more),
        (InstrumentsResult::Changed, 0, false)
    );
    assert_eq!(
        (
            next.trading_day,
            next.rev,
            next.phase,
            next.total,
            next.next_cursor.as_str()
        ),
        (20261111, 3, Some(InstrumentPhase::Manual), 11, "")
    );
    assert!(next.detail.contains("revision 3, not 2"), "{}", next.detail);
    // Starting again reads the new revision whole.
    let pages = all_pages(&ch, &query(0, 0, "", 4)).await;
    assert_eq!(pages.iter().map(|p| p.rows.len()).sum::<usize>(), 11);
    assert!(pages.iter().all(|p| p.rev == 3));
    assert!(!pages.iter().flat_map(|p| &p.rows).any(|r| r.symbol == "001381"));

    // Before any day is ready the newest header still answers how today stands.
    put_day(
        &mut c,
        &Day {
            day: 20261113,
            status: DayStatus::Failed,
            rev: 0,
            phase: None,
            rows: 0,
        },
        &[],
    )
    .await;
    sqlx::query("DELETE FROM quote_cna_instrument")
        .execute(&mut c)
        .await
        .unwrap();
    sqlx::query("DELETE FROM quote_instrument_day WHERE status = 2")
        .execute(&mut c)
        .await
        .unwrap();
    let none = ask(&ch, &query(0, 0, "", 0)).await;
    assert_eq!(
        (none.result, none.latest_day, none.latest_status),
        (InstrumentsResult::NotFound, 20261113, Some(DayStatus::Failed))
    );
    assert!(
        none.detail.contains("no day of the instrument master is ready"),
        "{}",
        none.detail
    );
    let days = ask_days(&ch).await;
    assert_eq!(
        (days.latest_day, days.latest_status, days.latest_ready()),
        (20261113, Some(DayStatus::Failed), None)
    );
    c.close().await.unwrap();
    let text = svc.metrics().await;
    assert_eq!(
        metric(&text, "query_total{kind=\"cna_instruments\",result=\"changed\"}"),
        Some(1)
    );
    svc.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_page_stays_within_the_byte_budget_of_a_client_page() {
    let dir = tempfile::tempdir().unwrap();
    let quote = dir.path().join("quote.sqlite3");
    quote_store(&quote, 4, &[]).await;
    // 1,500 shares with long names: more than one client page holds.
    let rows: Vec<InstrumentRow> = (0..1_500)
        .map(|i| {
            row(
                &format!("{:06}", 600_000 + i),
                "某某某某科技股份有限公司-UW",
                1,
                Some(1_000 + i64::from(i)),
                Some((1_100, 900, 10)),
            )
        })
        .collect();
    let mut c = connect(&quote).await;
    put_day(
        &mut c,
        &Day {
            day: 20261112,
            status: DayStatus::Ready,
            rev: 1,
            phase: Some(InstrumentPhase::Preopen),
            rows: 1_500,
        },
        &rows,
    )
    .await;
    c.close().await.unwrap();
    let store = InstrumentStore::sqlite_file(quote, "_quote_migrations", 4, Arc::new(DataMetrics::default()));
    let budget = InstrumentsQuery {
        max_bytes: INSTRUMENTS_MAX_PAGE_BYTES,
        ..query(0, 0, "", 2_000)
    };
    let first = store.page(&budget).await;
    let fits = INSTRUMENTS_MAX_PAGE_BYTES as usize / rows[0].wire_len();
    assert_eq!(
        (first.result, first.rows.len(), first.has_more),
        (InstrumentsResult::Ok, fits, true)
    );
    assert!(first.rows.iter().map(InstrumentRow::wire_len).sum::<usize>() <= INSTRUMENTS_MAX_PAGE_BYTES as usize);
    assert_eq!(first.next_cursor, first.rows.last().unwrap().symbol);
    let mut read = first.rows.len();
    let mut q = InstrumentsQuery {
        cursor: first.next_cursor.clone(),
        rev: first.rev,
        ..budget.clone()
    };
    loop {
        let page = store.page(&q).await;
        assert_eq!(page.result, InstrumentsResult::Ok);
        read += page.rows.len();
        if !page.has_more {
            break;
        }
        q.cursor = page.next_cursor;
    }
    assert_eq!(read, 1_500);
    // Without a byte budget the row limit alone holds (capped at 2,000).
    let whole = store.page(&query(0, 0, "", 5_000)).await;
    assert_eq!((whole.rows.len(), whole.has_more), (1_500, false));
    store.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unavailable_stores_say_why_and_recover() {
    let dir = tempfile::tempdir().unwrap();

    // No instrument store.
    let svc = start(config(dir.path(), BarsSource::None, PathBuf::new())).await;
    let ch = query_channel(&svc.ingest).await;
    let page = ask(&ch, &query(0, 0, "", 0)).await;
    assert_eq!(page.result, InstrumentsResult::Unavailable);
    assert!(
        page.detail.contains("[instruments] source = \"none\""),
        "{}",
        page.detail
    );
    let days = ask_days(&ch).await;
    assert_eq!(
        (days.result, days.days.len(), days.latest_day),
        (InstrumentsResult::Unavailable, 0, 0)
    );
    assert_eq!(metric(&svc.metrics().await, "instruments_source_ok"), Some(0));
    svc.stop().await;

    // A missing file, then a schema without the instrument tables, then the store as it should be.
    let metrics = Arc::new(DataMetrics::default());
    let quote = dir.path().join("q").join("quote.sqlite3");
    let store = InstrumentStore::sqlite_file(quote.clone(), "_quote_migrations", 4, metrics.clone());
    let page = store.page(&query(0, 0, "", 0)).await;
    assert_eq!(page.result, InstrumentsResult::Unavailable);
    assert!(page.detail.contains("does not exist"), "{}", page.detail);
    assert!(!quote.exists(), "the file is never created");
    quote_store(&quote, 3, &[]).await;
    assert!(store
        .check()
        .await
        .unwrap_err()
        .contains("schema version 3 is older than the required 4"));
    assert!(!store.status().ok && !metrics.query.instruments_source_ok());
    let mut c = connect(&quote).await;
    sqlx::raw_sql(QUOTE_INSTRUMENT_TABLES).execute(&mut c).await.unwrap();
    sqlx::query("INSERT INTO _quote_migrations (version, description, success, checksum, execution_time) VALUES (4, 'instrument', TRUE, x'00', 1)").execute(&mut c).await.unwrap();
    assert_eq!(store.check().await, Ok(4));
    let page = store.page(&query(0, 0, "", 0)).await;
    assert_eq!(page.result, InstrumentsResult::NotFound, "usable but empty");
    // A day kunlun-quote publishes while the store is open is read at once.
    for d in three_days() {
        put_day(&mut c, &d, &master()).await;
    }
    let page = store.page(&query(0, 0, "", 0)).await;
    assert_eq!(
        (page.result, page.trading_day, page.rows.len()),
        (InstrumentsResult::Ok, 20261111, 12)
    );
    assert_eq!(store.days(&InstrumentDaysQuery { request_id: 1 }).await.days.len(), 3);
    assert!(metrics.query.instruments_source_ok());
    // A table that disappears makes the read fail and the next query check again.
    sqlx::raw_sql("DROP TABLE quote_cna_instrument")
        .execute(&mut c)
        .await
        .unwrap();
    let page = store.page(&query(0, 0, "", 0)).await;
    assert_eq!(page.result, InstrumentsResult::Unavailable);
    assert!(
        page.detail.contains("reading the instrument master failed"),
        "{}",
        page.detail
    );
    assert!(!store.status().ok);
    c.close().await.unwrap();
    store.close().await;
}

/// `mysql_cross_db` against a real server: the quote tables live in a database of the same
/// instance (`KUNLUN_TEST_MYSQL_QUOTE_DB`, by default the URL's own database) and are read by
/// their qualified names through the data pool. Skipped unless `KUNLUN_TEST_MYSQL_URL` is set:
///
/// ```text
/// KUNLUN_TEST_MYSQL_URL='mysql://kunlun_test:<password>@<host>:3306/kunlun_test?ssl-mode=required'
/// KUNLUN_TEST_MYSQL_QUOTE_DB=kunlun_quote_test   # optional; the user needs SELECT (and, for the test, CREATE) there
/// cargo test -p kunlun-data --test instruments_query -- --include-ignored mysql
/// ```
mod mysql {
    use super::*;
    use kunlun_data::config::DatabaseConfig;
    use kunlun_data::db::pool::{DbPool, PoolHandle};
    use kunlun_data::db::DbTarget;

    const QUOTE_INSTRUMENT_TABLES_MYSQL: &str = include_str!("../../quote/migrations/mysql/0004_quote_instrument.sql");

    #[tokio::test]
    #[ignore = "needs a MySQL server; set KUNLUN_TEST_MYSQL_URL and pass --include-ignored"]
    async fn mysql_cross_db_reads_the_quote_database_by_qualified_name() {
        let Ok(url) = std::env::var("KUNLUN_TEST_MYSQL_URL") else {
            eprintln!("KUNLUN_TEST_MYSQL_URL is not set; skipping");
            return;
        };
        let target = DbTarget::from_url(&url).unwrap();
        let db = DbPool::open(&target, &DatabaseConfig::default()).await.unwrap();
        let own: String = sqlx::query_scalar("SELECT DATABASE()")
            .fetch_one(db.pool())
            .await
            .unwrap();
        let quote_db = std::env::var("KUNLUN_TEST_MYSQL_QUOTE_DB").unwrap_or(own);
        let mut c = db.pool().acquire().await.unwrap();
        sqlx::raw_sql(AssertSqlSafe(format!("USE {quote_db}")))
            .execute(&mut *c)
            .await
            .unwrap();
        sqlx::raw_sql("DROP TABLE IF EXISTS quote_instrument_day, quote_cna_instrument, _quote_migrations")
            .execute(&mut *c)
            .await
            .unwrap();
        sqlx::raw_sql(QUOTE_INSTRUMENT_TABLES_MYSQL)
            .execute(&mut *c)
            .await
            .unwrap();
        sqlx::raw_sql(
            "CREATE TABLE _quote_migrations (version BIGINT PRIMARY KEY, description TEXT NOT NULL, installed_on TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP, success BOOLEAN NOT NULL, checksum BLOB NOT NULL, execution_time BIGINT NOT NULL)"
        )
            .execute(&mut *c).await
            .unwrap();
        sqlx::raw_sql(
            "INSERT INTO _quote_migrations (version, description, success, checksum, execution_time) VALUES (1, 'core', TRUE, x'00', 1), (2, 'cna', TRUE, x'00', 1), (3, 'calendar', TRUE, x'00', 1), (4, 'instrument', TRUE, x'00', 1)"
        )
            .execute(&mut *c).await
            .unwrap();
        let mut conn = c.detach();
        for d in three_days() {
            put_day(&mut conn, &d, &master()).await;
        }
        let _ = conn.close().await;

        let store = InstrumentStore::mysql_cross_db(
            PoolHandle::fixed(db.clone()),
            &quote_db,
            "_quote_migrations",
            4,
            Arc::new(DataMetrics::default()),
        );
        assert_eq!(store.check().await, Ok(4));
        let days = store.days(&InstrumentDaysQuery { request_id: 1 }).await;
        assert_eq!(
            (days.result, days.latest_day, days.days.len()),
            (InstrumentsResult::Ok, 20261112, 3)
        );
        let mut q = query(0, 0, "", 5);
        let mut codes = Vec::new();
        loop {
            let page = store.page(&q).await;
            assert_eq!(
                (page.result, page.trading_day, page.rev),
                (InstrumentsResult::Ok, 20261111, 2),
                "{page:?}"
            );
            codes.extend(page.rows.iter().map(|r| r.symbol.clone()));
            if !page.has_more {
                break;
            }
            q.cursor = page.next_cursor;
            q.rev = page.rev;
        }
        assert_eq!(codes.len(), 12);
        assert!(codes.windows(2).all(|w| w[0] < w[1]));
        let first = store.page(&query(0, 0, "", 0)).await;
        assert_eq!(
            first.rows[1].name, "万  科Ａ",
            "names keep their full-width characters and spaces"
        );
        assert_eq!(store.page(&query(0, 1, "", 0)).await.result, InstrumentsResult::Changed);
        assert_eq!(
            store.page(&query(20261112, 0, "", 0)).await.result,
            InstrumentsResult::NotFound
        );
        let old = InstrumentStore::mysql_cross_db(
            PoolHandle::fixed(db.clone()),
            &quote_db,
            "_quote_migrations",
            5,
            Arc::new(DataMetrics::default()),
        );
        assert!(old.check().await.unwrap_err().contains("older than the required 5"));
        let missing = InstrumentStore::mysql_cross_db(
            PoolHandle::fixed(db.clone()),
            "kunlun_no_such_db",
            "_quote_migrations",
            4,
            Arc::new(DataMetrics::default()),
        );
        assert_eq!(
            missing.page(&query(0, 0, "", 0)).await.result,
            InstrumentsResult::Unavailable
        );
        sqlx::raw_sql(AssertSqlSafe(format!("DROP TABLE IF EXISTS {quote_db}.quote_instrument_day, {quote_db}.quote_cna_instrument, {quote_db}._quote_migrations")))
            .execute(db.pool()).await
            .unwrap();
        db.close().await;
    }
}
