//! Data queries (`0x11`, K23) end to end: a test client sends `[0x11][JSON DataQuery]` over a
//! `gateway_data` `RedundantChannel` with `send_request`, as the gateway does, and reads the
//! `BarsPage` replies of a running service whose `[bars] source = "sqlite_file"` points at a store
//! laid out like kunlun-quote's (`quote_cna_bar` from kunlun-quote's own migration file, versions
//! in `_quote_migrations`).
//!
//! - Keyset pages: limits, the exclusive cursor, `has_more` from the extra row (also when the rest
//!   is exactly one page), the forming bar, the byte budget of a client frame.
//! - The range rules (bars wholly inside), empty ranges, and every result kind the store decides.
//! - Unavailable stores (none, missing file, old schema) and their recovery; sources outside the
//!   allow-list and malformed queries get error replies, not dead-letter records.
//! - A query stuck on a locked store times out on its own while log batches keep flowing.

mod client;

use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use chrono::{NaiveDate, NaiveTime, TimeZone, Utc};
use client::{batch, channel as log_channel, free_addr, http_get, metric, send, wait_acked, wait_ready};
use kunlun_common::data_query::{BarsPage, BarsQuery, BarsResult, DataQuery, BARS_MAX_PAGE_BYTES, BAR_WIRE_LEN};
use kunlun_common::redundant_channel::{run_reconnect_loop, AckModel, RedundantChannel, RedundantConfig};
use kunlun_common::transport_tcp::TcpTransport;
use kunlun_common::uds_mux_protocol::{ChannelId, SHARD_ID_NONE};
use kunlun_data::app::{self, DataError, ShutdownReport};
use kunlun_data::config::{BarsSource, DataConfig, DatabaseConfig, DbBackend};
use kunlun_data::db::pool::DbPool;
use kunlun_data::db::{DbTarget, SqliteLocation};
use kunlun_data::log::dead_letter::DEAD_LETTER_DIR;
use kunlun_data::metrics::DataMetrics;
use kunlun_data::query::BarStore;
use sqlx::{AnyConnection, AssertSqlSafe, Connection};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

/// kunlun-quote's bar table, exactly as its SQLite migration creates it.
const QUOTE_BAR_TABLE: &str = include_str!("../../quote/migrations/sqlite/0002_quote_cna.sql");
/// sqlx's migration bookkeeping table under kunlun-quote's name.
const QUOTE_MIGRATIONS: &str = "CREATE TABLE IF NOT EXISTS _quote_migrations (version BIGINT PRIMARY KEY, description TEXT NOT NULL, installed_on TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP, success BOOLEAN NOT NULL, checksum BLOB NOT NULL, execution_time BIGINT NOT NULL)";

const P: i64 = 300_000_000;
const MINUTE: i64 = 60_000_000;

/// UTC microseconds of `hh:mm` Shanghai time on `day`.
fn sh(day: (i32, u32, u32), hh: u32, mm: u32) -> i64 {
    let local = NaiveDate::from_ymd_opt(day.0, day.1, day.2)
        .unwrap()
        .and_time(NaiveTime::from_hms_opt(hh, mm, 0).unwrap());
    Utc.from_utc_datetime(&(local - chrono::Duration::hours(8)))
        .timestamp_micros()
}

const THU: (i32, u32, u32) = (2026, 10, 29);
const FRI: (i32, u32, u32) = (2026, 10, 30);
const SAT: (i32, u32, u32) = (2026, 10, 31);

/// The 48 bar ends of an A-share trading day (09:35 … 11:30, 13:05 … 15:00 Shanghai).
fn day_ends(day: (i32, u32, u32)) -> Vec<i64> {
    let morning = (0..24).map(|i| sh(day, 9, 35) + i * P);
    let afternoon = (0..24).map(|i| sh(day, 13, 5) + i * P);
    morning.chain(afternoon).collect()
}

/// One stored bar: prices from its index, at scale 2.
struct Seed {
    symbol: &'static str,
    end: i64,
    close_m: i64,
    is_final: bool,
}

/// Create kunlun-quote's tables in a new SQLite file at `path` (journal mode `journal`), record
/// schema versions `1..=version`, and store `bars`.
async fn quote_store(path: &Path, version: i64, journal: &str, bars: &[Seed]) {
    let url = kunlun_db::sqlite_url(&SqliteLocation::File(path.to_path_buf()), true);
    sqlx::any::install_default_drivers();
    let mut c = AnyConnection::connect(&url).await.unwrap();
    sqlx::raw_sql(AssertSqlSafe(format!("PRAGMA journal_mode = {journal}")))
        .execute(&mut c)
        .await
        .unwrap();
    sqlx::raw_sql(QUOTE_BAR_TABLE).execute(&mut c).await.unwrap();
    sqlx::raw_sql(QUOTE_MIGRATIONS).execute(&mut c).await.unwrap();
    for v in 1..=version {
        sqlx::query("INSERT INTO _quote_migrations (version, description, success, checksum, execution_time) VALUES (?, 'quote', TRUE, x'00', 1)")
            .bind(v)
            .execute(&mut c).await
            .unwrap();
    }
    add_bars(&mut c, bars).await;
    c.close().await.unwrap();
}

async fn add_bars(c: &mut AnyConnection, bars: &[Seed]) {
    let mut tx = c.begin().await.unwrap();
    for b in bars {
        let day: i64 = chrono::DateTime::from_timestamp_micros(b.end + 8 * 3_600_000_000)
            .unwrap()
            .format("%Y%m%d")
            .to_string()
            .parse()
            .unwrap();
        sqlx::query(
            "INSERT INTO quote_cna_bar (symbol, period_s, bar_end_us, trading_day, open_m, high_m, low_m, close_m, px_scale, volume, is_final, rev, source, first_seen_us, updated_us) VALUES (?, 300, ?, ?, ?, ?, ?, ?, 2, ?, ?, 1, 'file', ?, ?)"
        )
            .bind(b.symbol)
            .bind(b.end)
            .bind(day)
            .bind(b.close_m - 50)
            .bind(b.close_m + 100)
            .bind(b.close_m - 100)
            .bind(b.close_m)
            .bind(b.close_m / 10)
            .bind(i64::from(b.is_final))
            .bind(b.end)
            .bind(b.end)
            .execute(&mut *tx).await
            .unwrap();
    }
    tx.commit().await.unwrap();
}

/// Two trading days of 600519 (the last bar of Friday still forming) and one bar of 000001.
fn two_days() -> Vec<Seed> {
    let mut v: Vec<Seed> = day_ends(THU)
        .into_iter()
        .chain(day_ends(FRI))
        .enumerate()
        .map(|(i, end)| Seed {
            symbol: "600519",
            end,
            close_m: 170_000 + (i as i64),
            is_final: true,
        })
        .collect();
    v.last_mut().unwrap().is_final = false;
    v.push(Seed {
        symbol: "000001",
        end: sh(FRI, 9, 35),
        close_m: 1_150,
        is_final: true,
    });
    v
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
    cfg.bars.source = source;
    cfg.bars.sqlite_path = quote_file;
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

/// The gateway's side of K23: a `gateway_data` channel with one slot.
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

fn query(symbol: &str, from_us: i64, to_us: i64) -> BarsQuery {
    BarsQuery {
        request_id: 1,
        market: 2,
        symbol: symbol.into(),
        period_s: 300,
        from_us,
        to_us,
        cursor_us: 0,
        limit: 0,
        include_forming: false,
    }
}

/// Send one query and decode its page; `Err` carries an error reply.
async fn ask(ch: &Arc<RedundantChannel<TcpTransport>>, q: &BarsQuery) -> Result<BarsPage, String> {
    let payload = DataQuery::CnaBars(q.clone()).encode().unwrap();
    let reply = ch
        .send_request(Bytes::from(payload), Duration::from_secs(10))
        .await
        .map_err(|e| e.to_string())?;
    let page = BarsPage::decode(&reply).unwrap();
    assert_eq!(page.request_id, q.request_id, "the page answers its query");
    Ok(page)
}

/// Every page of `q` from its cursor on, with `limit` bars per page.
async fn all_pages(ch: &Arc<RedundantChannel<TcpTransport>>, q: &BarsQuery, limit: u16) -> Vec<BarsPage> {
    let mut q = BarsQuery { limit, ..q.clone() };
    let mut pages = Vec::new();
    loop {
        q.request_id += 1;
        let page = ask(ch, &q).await.unwrap();
        assert_eq!(page.result, BarsResult::Ok, "{page:?}");
        q.cursor_us = page.next_cursor_us;
        let more = page.has_more;
        pages.push(page);
        if !more {
            return pages;
        }
        assert!(pages.len() < 100, "paging never ended");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pages_follow_the_keyset_cursor_inside_the_range() {
    let dir = tempfile::tempdir().unwrap();
    let quote = dir.path().join("quote").join("quote.sqlite3");
    std::fs::create_dir_all(quote.parent().unwrap()).unwrap();
    quote_store(&quote, 2, "wal", &two_days()).await;
    let svc = start(config(dir.path(), BarsSource::SqliteFile, quote.clone())).await;
    let ch = query_channel(&svc.ingest).await;

    // Both days, whole: 95 complete bars (Friday's last one is still forming).
    let whole = query("600519", sh(THU, 9, 30), sh(FRI, 15, 0));
    let pages = all_pages(&ch, &whole, 30).await;
    assert_eq!(pages.iter().map(|p| p.bars.len()).collect::<Vec<_>>(), [30, 30, 30, 5]);
    let ends: Vec<i64> = pages.iter().flat_map(|p| p.bars.iter().map(|b| b.bar_end_us)).collect();
    let mut expected: Vec<i64> = day_ends(THU).into_iter().chain(day_ends(FRI)).collect();
    expected.pop();
    assert_eq!(ends, expected, "no bar twice, none missed: the cursor is exclusive");
    for w in pages.windows(2) {
        assert_eq!(
            w[0].next_cursor_us,
            w[0].bars.last().unwrap().bar_end_us,
            "the next cursor is the end of the page's last bar"
        );
        assert!(w[0].has_more);
    }
    assert!(pages.iter().flat_map(|p| &p.bars).all(|b| b.is_final));
    let first = &pages[0].bars[0];
    assert_eq!(
        (
            first.open.as_str(),
            first.high.as_str(),
            first.low.as_str(),
            first.close.as_str()
        ),
        ("1699.50", "1701.00", "1699.00", "1700.00")
    );
    assert_eq!((first.volume, first.rev), (17_000, 1));

    // The rest is exactly one page: the extra row is missing, so has_more is already false.
    let pages = all_pages(&ch, &whole, 19).await;
    assert_eq!(pages.len(), 5);
    assert!(pages.iter().all(|p| p.bars.len() == 19));
    // With the forming bar.
    let forming = BarsQuery {
        include_forming: true,
        ..whole.clone()
    };
    let pages = all_pages(&ch, &forming, 500).await;
    assert_eq!(pages.len(), 1);
    assert_eq!(pages[0].bars.len(), 96);
    assert!(!pages[0].bars.last().unwrap().is_final);
    // Limits: 0 is the default, larger ones are capped at 1,000.
    assert_eq!(
        ask(
            &ch,
            &BarsQuery {
                limit: 0,
                ..whole.clone()
            }
        )
        .await
        .unwrap()
        .bars
        .len(),
        95
    );
    assert_eq!(
        ask(
            &ch,
            &BarsQuery {
                limit: 5_000,
                ..whole.clone()
            }
        )
        .await
        .unwrap()
        .bars
        .len(),
        95
    );

    // Only bars wholly inside [from, to]: 09:30-10:00 holds 09:35 ... 10:00.
    let page = ask(&ch, &query("600519", sh(FRI, 9, 30), sh(FRI, 10, 0)))
        .await
        .unwrap();
    assert_eq!(
        page.bars.iter().map(|b| b.bar_end_us).collect::<Vec<_>>(),
        (1..=6).map(|i| sh(FRI, 9, 30) + i * P).collect::<Vec<_>>()
    );
    assert!(!page.has_more);
    // 09:31-10:04 holds 09:40 ... 10:00 only (09:35 began before 09:31, 10:05 ends after 10:04).
    let page = ask(&ch, &query("600519", sh(FRI, 9, 31), sh(FRI, 10, 4)))
        .await
        .unwrap();
    assert_eq!(page.bars.len(), 5);
    // A cursor inside the range continues after it.
    let page = ask(
        &ch,
        &BarsQuery {
            cursor_us: sh(FRI, 9, 45),
            ..query("600519", sh(FRI, 9, 30), sh(FRI, 10, 0))
        },
    )
    .await
    .unwrap();
    assert_eq!(page.bars.first().map(|b| b.bar_end_us), Some(sh(FRI, 9, 50)));
    assert_eq!(page.bars.len(), 3);

    // Ranges without bars are answered at once, as ok and complete.
    for (from, to) in [
        (sh(SAT, 9, 30), sh(SAT, 15, 0)),
        (sh(FRI, 11, 30), sh(FRI, 13, 0)),
        (sh(FRI, 9, 0), sh(FRI, 9, 30)),
        (sh(FRI, 10, 0), sh(FRI, 10, 0)),
    ] {
        let page = ask(&ch, &query("600519", from, to)).await.unwrap();
        assert_eq!(
            (page.result, page.bars.len(), page.has_more),
            (BarsResult::Ok, 0, false),
            "{from}..{to}"
        );
    }

    // Every result the store or the query rules decide.
    let range = (sh(FRI, 9, 30), sh(FRI, 15, 0));
    let cases = [
        (
            query("300750", range.0, range.1),
            BarsResult::UnknownSymbol,
            "no bar of 300750 was ever stored",
        ),
        (
            BarsQuery {
                market: 1,
                ..query("EURUSD", range.0, range.1)
            },
            BarsResult::UnknownSymbol,
            "not an A-share symbol",
        ),
        (
            BarsQuery {
                period_s: 60,
                ..query("600519", range.0, range.1)
            },
            BarsResult::UnsupportedPeriod,
            "300-second",
        ),
        (
            query("600519", range.0 + 1_000_000, range.1),
            BarsResult::InvalidRange,
            "whole minutes",
        ),
        (
            query("600519", range.1, range.0),
            BarsResult::InvalidRange,
            "from <= to",
        ),
        (
            BarsQuery {
                cursor_us: range.1 + MINUTE,
                ..query("600519", range.0, range.1)
            },
            BarsResult::InvalidRange,
            "cursor",
        ),
    ];
    for (q, result, detail) in cases {
        let page = ask(&ch, &q).await.unwrap();
        assert_eq!(
            (page.result, page.bars.len(), page.has_more),
            (result, 0, false),
            "{q:?}"
        );
        assert!(page.detail.contains(detail), "{q:?}: {}", page.detail);
    }
    // A symbol with a bar elsewhere is known: its empty range is ok.
    assert_eq!(
        ask(&ch, &query("000001", sh(THU, 9, 30), sh(THU, 15, 0)))
            .await
            .unwrap()
            .result,
        BarsResult::Ok
    );

    let text = svc.metrics().await;
    assert!(
        metric(&text, "query_total{kind=\"cna_bars\",result=\"unknown_symbol\"}").unwrap() >= 2,
        "{text}"
    );
    assert_eq!(
        metric(&text, "query_total{kind=\"cna_bars\",result=\"invalid_range\"}"),
        Some(3)
    );
    assert_eq!(metric(&text, "bars_source_ok"), Some(1));
    let (_, ready) = http_get(&svc.admin, "/ready").await.unwrap();
    let ready: serde_json::Value = serde_json::from_str(&ready).unwrap();
    assert_eq!(
        ready["bars"],
        serde_json::json!({ "source": "sqlite_file", "ok": true, "schema_version": 2, "reason": null })
    );
    svc.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_page_never_outgrows_a_client_frame() {
    let dir = tempfile::tempdir().unwrap();
    let quote = dir.path().join("quote.sqlite3");
    let start_us = sh(THU, 9, 35);
    let many: Vec<Seed> = (0..1_000)
        .map(|i| Seed {
            symbol: "600000",
            end: start_us + i * P,
            close_m: 1_000 + i,
            is_final: true,
        })
        .collect();
    quote_store(&quote, 2, "wal", &many).await;
    let store = BarStore::sqlite_file(quote, "_quote_migrations", 2, Arc::new(DataMetrics::default()));
    let q = BarsQuery {
        limit: 1_000,
        ..query("600000", sh(THU, 9, 30), start_us + 1_000 * P)
    };
    let page = store.page(&q).await;
    let fits = BARS_MAX_PAGE_BYTES / BAR_WIRE_LEN;
    assert_eq!(
        (page.result, page.bars.len(), page.has_more),
        (BarsResult::Ok, fits, true)
    );
    assert_eq!(page.next_cursor_us, start_us + (fits as i64 - 1) * P);
    let rest = store
        .page(&BarsQuery {
            cursor_us: page.next_cursor_us,
            ..q
        })
        .await;
    assert_eq!((rest.bars.len(), rest.has_more), (1_000 - fits, false));
    store.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unavailable_stores_say_why_and_recover() {
    let dir = tempfile::tempdir().unwrap();
    let range = query("600519", sh(FRI, 9, 30), sh(FRI, 15, 0));

    // No bar store.
    let svc = start(config(dir.path(), BarsSource::None, PathBuf::new())).await;
    let ch = query_channel(&svc.ingest).await;
    let page = ask(&ch, &range).await.unwrap();
    assert_eq!(page.result, BarsResult::Unavailable);
    assert!(page.detail.contains("source = \"none\""), "{}", page.detail);
    assert_eq!(metric(&svc.metrics().await, "bars_source_ok"), Some(0));
    svc.stop().await;

    // mysql_cross_db while this service runs on SQLite: there is no MySQL to read.
    let svc = start(config(&dir.path().join("b"), BarsSource::MysqlCrossDb, PathBuf::new())).await;
    let ch = query_channel(&svc.ingest).await;
    let page = ask(&ch, &range).await.unwrap();
    assert_eq!(page.result, BarsResult::Unavailable);
    assert!(page.detail.contains("backend is sqlite"), "{}", page.detail);
    svc.stop().await;

    // A missing file, then a schema older than required, then the store as it should be.
    let metrics = Arc::new(DataMetrics::default());
    let quote = dir.path().join("q").join("quote.sqlite3");
    let store = BarStore::sqlite_file(quote.clone(), "_quote_migrations", 2, metrics.clone());
    let page = store.page(&range).await;
    assert_eq!(page.result, BarsResult::Unavailable);
    assert!(
        page.detail.contains("does not exist") && page.detail.contains("start kunlun-quote once"),
        "{}",
        page.detail
    );
    assert!(!quote.exists(), "the file is never created");
    std::fs::create_dir_all(quote.parent().unwrap()).unwrap();
    quote_store(&quote, 1, "wal", &two_days()).await;
    let page = store.page(&range).await;
    assert_eq!(
        page.result,
        BarsResult::Unavailable,
        "a failed check waits before the next one"
    );
    assert!(page.detail.contains("does not exist"), "{}", page.detail);
    assert!(store
        .check()
        .await
        .unwrap_err()
        .contains("schema version 1 is older than the required 2"));
    assert!(!store.status().ok);
    assert!(!metrics.query.bars_source_ok());
    let mut c = AnyConnection::connect(&kunlun_db::sqlite_url(&SqliteLocation::File(quote.clone()), false))
        .await
        .unwrap();
    sqlx::query("INSERT INTO _quote_migrations (version, description, success, checksum, execution_time) VALUES (2, 'cna', TRUE, x'00', 1)").execute(&mut c).await.unwrap();
    assert_eq!(store.check().await, Ok(2));
    let page = store.page(&range).await;
    assert_eq!((page.result, page.bars.len()), (BarsResult::Ok, 47));
    assert!(metrics.query.bars_source_ok());
    // Bars kunlun-quote adds while the store is open are read at once.
    add_bars(
        &mut c,
        &[Seed {
            symbol: "300750",
            end: sh(FRI, 9, 35),
            close_m: 21_000,
            is_final: true,
        }],
    )
    .await;
    assert_eq!(
        store
            .page(&query("300750", range.from_us, range.to_us))
            .await
            .bars
            .len(),
        1
    );
    c.close().await.unwrap();
    store.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn queries_from_other_sources_or_malformed_get_error_replies() {
    let dir = tempfile::tempdir().unwrap();
    let quote = dir.path().join("quote.sqlite3");
    quote_store(&quote, 2, "wal", &two_days()).await;
    let mut cfg = config(dir.path(), BarsSource::SqliteFile, quote);
    let only: IpAddr = "192.0.2.77".parse().unwrap();
    cfg.ingest.allowed_peers = vec![only];
    let svc = start(cfg).await;
    let ch = query_channel(&svc.ingest).await;
    let err = ask(&ch, &query("600519", sh(FRI, 9, 30), sh(FRI, 15, 0)))
        .await
        .unwrap_err();
    assert!(err.contains("peer not allowed"), "{err}");
    let dead_letters = dir.path().join("data").join(DEAD_LETTER_DIR);
    assert!(!dead_letters.exists(), "a refused query is no dead-letter record");
    let text = svc.metrics().await;
    assert_eq!(
        metric(&text, "query_refused_total{reason=\"peer_not_allowed\"}"),
        Some(1)
    );
    svc.stop().await;

    let dir = tempfile::tempdir().unwrap();
    let mut cfg = config(dir.path(), BarsSource::None, PathBuf::new());
    cfg.system_store.enabled = false;
    let svc = start(cfg).await;
    let ch = query_channel(&svc.ingest).await;
    for bad in [&b"\x11{\"kind\":\"fx_ticks\"}"[..], b"\x11not json"] {
        let err = ch
            .send_request(Bytes::copy_from_slice(bad), Duration::from_secs(10))
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("not a data query message"), "{err}");
    }
    // A system store read is not served while the system store is disabled.
    let system = b"\x11{\"kind\":\"system_digest\",\"request_id\":1}";
    let err = ch
        .send_request(Bytes::from_static(system), Duration::from_secs(10))
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("system_digest is not served"), "{err}");
    assert_eq!(
        metric(&svc.metrics().await, "query_refused_total{reason=\"malformed\"}"),
        Some(3)
    );
    svc.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stuck_query_times_out_while_log_batches_keep_flowing() {
    let dir = tempfile::tempdir().unwrap();
    let quote = dir.path().join("quote.sqlite3");
    // A rollback-journal file, so the test can lock readers out.
    quote_store(&quote, 2, "delete", &two_days()).await;
    let mut cfg = config(dir.path(), BarsSource::SqliteFile, quote.clone());
    cfg.query.max_concurrent = 1;
    cfg.query.timeout_ms = 800;
    let svc = start(cfg).await;
    let ch = query_channel(&svc.ingest).await;
    let range = query("600519", sh(FRI, 9, 30), sh(FRI, 15, 0));
    assert_eq!(ask(&ch, &range).await.unwrap().result, BarsResult::Ok);

    // kunlun-quote (here: the test) holds the file locked: reads wait.
    let mut owner = AnyConnection::connect(&kunlun_db::sqlite_url(&SqliteLocation::File(quote.clone()), false))
        .await
        .unwrap();
    sqlx::raw_sql("BEGIN EXCLUSIVE").execute(&mut owner).await.unwrap();
    let started = std::time::Instant::now();
    let stuck = {
        let (ch, q) = (ch.clone(), range.clone());
        tokio::spawn(async move { ask(&ch, &q).await })
    };
    let waiting = {
        let (ch, q) = (
            ch.clone(),
            BarsQuery {
                request_id: 2,
                ..range.clone()
            },
        );
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            ask(&ch, &q).await
        })
    };
    // Meanwhile a log batch is taken, stored, and acknowledged.
    let logs = log_channel(&svc.ingest).await;
    send(&logs, batch(77, 1, 50).encode().unwrap()).await;
    wait_acked(&logs, Duration::from_millis(700)).await;
    assert!(
        started.elapsed() < Duration::from_millis(800),
        "the log batch did not wait for the query"
    );
    // One query runs (stuck on the lock), the other waits for the only turn.
    tokio::time::sleep(Duration::from_millis(300).saturating_sub(started.elapsed())).await;
    let text = svc.metrics().await;
    assert_eq!(
        (metric(&text, "query_inflight"), metric(&text, "query_waiting")),
        (Some(1), Some(1)),
        "{text}"
    );

    let page = stuck.await.unwrap().unwrap();
    assert_eq!(page.result, BarsResult::Unavailable);
    assert_eq!(page.detail, "the query timed out");
    let page = waiting.await.unwrap().unwrap();
    assert_eq!(page.result, BarsResult::Unavailable);
    assert!(page.detail.contains("timed out"), "{}", page.detail);
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "answered by the time limit, not by the lock"
    );
    sqlx::raw_sql("ROLLBACK").execute(&mut owner).await.unwrap();
    owner.close().await.unwrap();

    let db = open(&dir.path().join("db").join("kunlun.sqlite3")).await;
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM log_event")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(n, 50);
    db.close().await;
    // The store answers again once the lock is gone (the failed read only asks for a new check).
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if ask(&ch, &range).await.unwrap().result == BarsResult::Ok {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "the store never came back");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    svc.stop().await;
}

async fn open(path: &Path) -> DbPool {
    let target = DbTarget::sqlite(SqliteLocation::File(path.to_path_buf())).unwrap();
    DbPool::open_existing(&target, &DatabaseConfig::default())
        .await
        .unwrap()
}

/// `mysql_cross_db` against a real server: the quote tables live in a database of the same
/// instance (`KUNLUN_TEST_MYSQL_QUOTE_DB`, by default the URL's own database) and are read by
/// their qualified names through the data pool. Skipped unless `KUNLUN_TEST_MYSQL_URL` is set:
///
/// ```text
/// KUNLUN_TEST_MYSQL_URL='mysql://kunlun_test:<password>@<host>:3306/kunlun_test?ssl-mode=required'
/// KUNLUN_TEST_MYSQL_QUOTE_DB=kunlun_quote_test   # optional; the user needs SELECT (and, for the test, CREATE) there
/// cargo test -p kunlun-data --test bars_query -- --include-ignored mysql
/// ```
mod mysql {
    use super::*;
    use kunlun_data::db::pool::PoolHandle;

    const QUOTE_BAR_TABLE_MYSQL: &str = include_str!("../../quote/migrations/mysql/0002_quote_cna.sql");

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
        sqlx::raw_sql("DROP TABLE IF EXISTS quote_cna_bar, _quote_migrations")
            .execute(&mut *c)
            .await
            .unwrap();
        sqlx::raw_sql(QUOTE_BAR_TABLE_MYSQL).execute(&mut *c).await.unwrap();
        sqlx::raw_sql(
            "CREATE TABLE _quote_migrations (version BIGINT PRIMARY KEY, description TEXT NOT NULL, installed_on TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP, success BOOLEAN NOT NULL, checksum BLOB NOT NULL, execution_time BIGINT NOT NULL)"
        )
            .execute(&mut *c).await
            .unwrap();
        sqlx::raw_sql("INSERT INTO _quote_migrations (version, description, success, checksum, execution_time) VALUES (1, 'core', TRUE, x'00', 1), (2, 'cna', TRUE, x'00', 1)")
            .execute(&mut *c).await
            .unwrap();
        let mut conn = c.detach();
        add_bars(&mut conn, &two_days()).await;
        let _ = conn.close().await;

        let store = BarStore::mysql_cross_db(
            PoolHandle::fixed(db.clone()),
            &quote_db,
            "_quote_migrations",
            2,
            Arc::new(DataMetrics::default()),
        );
        assert_eq!(store.check().await, Ok(2));
        let whole = query("600519", sh(THU, 9, 30), sh(FRI, 15, 0));
        let mut q = BarsQuery {
            limit: 40,
            ..whole.clone()
        };
        let mut ends = Vec::new();
        loop {
            let page = store.page(&q).await;
            assert_eq!(page.result, BarsResult::Ok, "{page:?}");
            ends.extend(page.bars.iter().map(|b| b.bar_end_us));
            if !page.has_more {
                break;
            }
            q.cursor_us = page.next_cursor_us;
        }
        assert_eq!(ends.len(), 95);
        assert!(ends.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(
            store.page(&query("300750", whole.from_us, whole.to_us)).await.result,
            BarsResult::UnknownSymbol
        );
        assert_eq!(
            store
                .page(&query("600519", sh(SAT, 9, 30), sh(SAT, 15, 0)))
                .await
                .result,
            BarsResult::Ok
        );
        let old = BarStore::mysql_cross_db(
            PoolHandle::fixed(db.clone()),
            &quote_db,
            "_quote_migrations",
            3,
            Arc::new(DataMetrics::default()),
        );
        assert!(old.check().await.unwrap_err().contains("older than the required 3"));
        let missing = BarStore::mysql_cross_db(
            PoolHandle::fixed(db.clone()),
            "kunlun_no_such_db",
            "_quote_migrations",
            2,
            Arc::new(DataMetrics::default()),
        );
        assert_eq!(missing.page(&whole).await.result, BarsResult::Unavailable);
        sqlx::raw_sql(AssertSqlSafe(format!(
            "DROP TABLE IF EXISTS {quote_db}.quote_cna_bar, {quote_db}._quote_migrations"
        )))
        .execute(db.pool())
        .await
        .unwrap();
        db.close().await;
    }
}
