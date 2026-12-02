//! `kunlun-quote bars-refetch` against a local stub of Tencent's K-line endpoint and a SQLite
//! store: Sina's bars rewritten with the next revision under Tencent's name (changed and
//! relabeled counted apart), bars inserted, the bars of other sources kept, a stored bar the
//! answer lacks counted as unavailable, a second run that changes nothing, `--replace all`; a dry
//! run that writes nothing and lists the largest price differences; the list without `--dry-run`
//! or `--yes`; the refusals (a running service, bars waiting in the MySQL buffer, an unreachable
//! primary); failing symbols beside answering ones; the range from the answers after the close and
//! during a session, and a given range. One test needs a MySQL server and is ignored by default.

mod common;

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{Datelike, NaiveDate, TimeZone};
use common::*;
use kunlun_common::market::MarketParams;
use kunlun_common::quote::cna::CnaBar;
use kunlun_db::pool::DbPool;
use kunlun_db::{DbBackend, DbTarget};
use kunlun_quote::config::{Password, QuoteConfig, SourceKind, QUOTE_DB};
use kunlun_quote::core::clock::Clock;
use kunlun_quote::markets::cna::schedule::{bar_ends, fetch_windows};
use kunlun_quote::metrics::QuoteMetrics;
use kunlun_quote::store::cli::Outcome;
use kunlun_quote::store::refetch::{bars_refetch, RefetchArgs, Replace};
use kunlun_quote::store::rows::BarRow;
use kunlun_quote::store::{schema, sql, Store};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// Tencent's answer of 2026-11-16 for `param=sh600519,m5,,3`: 14:50, 14:55, 15:00.
const TX_600519: &str = include_str!("fixtures/tencent/sh600519_3.json");
/// `Date` of an answer after the close of Monday 2026-11-16 (15:16:28 in Shanghai).
const AFTER_CLOSE: &str = "Mon, 16 Nov 2026 07:16:28 GMT";
/// `Date` of an answer at 10:00 of Monday 2026-11-16.
const AT_TEN: &str = "Mon, 16 Nov 2026 02:00:00 GMT";

/// The stub of Tencent's endpoint: the answer (status, body) per code (`sh600519`; status 0
/// answers nothing for 3 s), the `Date` it sends, and the codes asked for in order.
#[derive(Clone, Default)]
struct Stub {
    answers: Arc<Mutex<HashMap<String, (u16, String)>>>,
    date: Arc<Mutex<String>>,
    asked: Arc<Mutex<Vec<String>>>,
}

impl Stub {
    fn answer(&self, code: &str, status: u16, body: String) {
        self.answers.lock().unwrap().insert(code.into(), (status, body));
    }

    fn date(&self, date: &str) {
        *self.date.lock().unwrap() = date.into();
    }

    fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }
}

/// Start the stub; returns its address.
async fn serve() -> (SocketAddr, Stub) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let stub = Stub::default();
    stub.date(AFTER_CLOSE);
    let s = stub.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                return;
            };
            let s = s.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                let mut got = 0;
                while !buf[..got].windows(4).any(|w| w == b"\r\n\r\n") {
                    match sock.read(&mut buf[got..]).await {
                        Ok(0) | Err(_) => {
                            return;
                        }
                        Ok(k) => got += k,
                    }
                }
                let head = String::from_utf8_lossy(&buf[..got]).to_string();
                let path = head.split_whitespace().nth(1).unwrap_or_default().to_string();
                let code: String = path
                    .split("param=")
                    .nth(1)
                    .unwrap_or_default()
                    .chars()
                    .take(8)
                    .collect();
                s.asked.lock().unwrap().push(code.clone());
                let answer = s.answers.lock().unwrap().get(&code).cloned();
                let Some((status, body)) = answer else {
                    return;
                };
                if status == 0 {
                    tokio::time::sleep(Duration::from_secs(3)).await;
                    return;
                }
                let date = s.date.lock().unwrap().clone();
                let resp = format!(
                    "HTTP/1.1 {status} X\r\nServer: TAPISIX/3.3.2\r\nDate: {date}\r\nContent-Type: text/html; charset=UTF-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            });
        }
    });
    (addr, stub)
}

/// The test configuration with Tencent's endpoint on the stub and a short history timeout.
fn quote_config(dir: &Path, addr: SocketAddr) -> QuoteConfig {
    let mut cfg = config(dir);
    // Tencent is the primary source, which bars-refetch asks without --source.
    cfg.markets.cna.source.kind = SourceKind::Tencent;
    cfg.markets.cna.source.tencent.base_url = format!("http://{addr}/appstock/app/kline/mkline");
    cfg.markets.cna.source.history_timeout_ms = 1_000;
    cfg
}

fn day(m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, m, d).unwrap()
}

/// The 48 bar ends of `d`, oldest first.
fn ends_of(d: NaiveDate) -> Vec<i64> {
    bar_ends(&fetch_windows(&MarketParams::cna_default().sessions), 300)
        .iter()
        .map(|t| {
            tz().from_local_datetime(&d.and_time(*t))
                .single()
                .unwrap()
                .timestamp_micros()
        })
        .collect()
}

fn local(us: i64) -> chrono::NaiveDateTime {
    chrono::DateTime::from_timestamp_micros(us)
        .unwrap()
        .with_timezone(&tz())
        .naive_local()
}

/// The newest `n` bars of weekdays that have started by `now` (the forming one included), without
/// the ends of `skip`, oldest first: the window the endpoint answers with.
fn window(now: i64, n: usize, skip: &[i64]) -> Vec<i64> {
    let mut out = Vec::new();
    let mut d = local(now).date();
    while out.len() < n {
        if d.weekday().number_from_monday() <= 5 {
            for e in ends_of(d).into_iter().rev() {
                if e - P < now && !skip.contains(&e) && out.len() < n {
                    out.push(e);
                }
            }
        }
        d = d.pred_opt().unwrap();
    }
    out.reverse();
    out
}

/// Tencent's prices of the bar ending at `end`: open, high, low, close.
fn truth(end: i64) -> [String; 4] {
    let c = 1_000 + (end / P).rem_euclid(50);
    let p = |x: i64| format!("{}.{:02}", x / 100, x % 100);
    [p(c), p(c + 2), p(c - 1), p(c + 1)]
}

/// Tencent's answer for `code` with the bars ending at `ends` (123.40 lots each).
fn body(code: &str, ends: &[i64]) -> String {
    let rows: Vec<String> = ends
        .iter()
        .map(|e| {
            let [o, h, l, c] = truth(*e);
            format!(
                r#"["{}","{o}","{c}","{h}","{l}","123.40",{{}},"0.10"]"#,
                local(*e).format("%Y%m%d%H%M")
            )
        })
        .collect();
    format!(
        r#"{{"code":0,"msg":"","data":{{"{code}":{{"qt":{{"{code}":["1","name"]}},"m5":[{}],"prec":"10.00"}}}}}}"#,
        rows.join(",")
    )
}

/// A stored bar of `symbol` ending at `end`, given by `source` at revision `rev`: Tencent's
/// values with the high moved by `off` cents.
fn stored(symbol: &str, end: i64, source: &str, rev: u32, off: i64) -> BarRow {
    let [open, high, low, close] = truth(end);
    let cents: i64 = high.replace('.', "").parse().unwrap();
    let high = format!("{}.{:02}", (cents + off) / 100, (cents + off) % 100);
    let trading_day = local(end).format("%Y%m%d").to_string().parse().unwrap();
    BarRow {
        symbol: symbol.into(),
        period_s: 300,
        trading_day,
        bar: CnaBar {
            bar_end_us: end,
            open,
            high,
            low,
            close,
            volume: 12_340,
            is_final: true,
            rev,
        },
        source: source.into(),
        first_seen_us: end + 1,
        updated_us: end + 2,
    }
}

/// Write `rows` through the service's store.
async fn seed(db: &kunlun_quote::config::DatabaseConfig, rows: Vec<BarRow>) {
    let (store, rt) = Store::open(db, Arc::new(QuoteMetrics::default()), None).await.unwrap();
    store.bars(rows);
    assert!(store.flush(WAIT).await);
    assert!(rt.close(&store, WAIT).await);
}

/// Every stored bar of `symbol`, oldest first.
async fn stored_of(cfg: &QuoteConfig, symbol: &str) -> Vec<BarRow> {
    let conn = cfg.database.connection();
    let pool = DbPool::open_existing(&DbTarget::from_config(&conn).unwrap(), &conn)
        .await
        .unwrap();
    let mut c = pool.pool().acquire().await.unwrap();
    let rows = sql::bars_of_days(&mut c, symbol, 300, 0, u32::MAX).await.unwrap();
    drop(c);
    pool.close().await;
    rows
}

/// The stored bars of `symbol` on `d`.
async fn stored_on(cfg: &QuoteConfig, symbol: &str, d: NaiveDate) -> Vec<BarRow> {
    let n: u32 = d.format("%Y%m%d").to_string().parse().unwrap();
    stored_of(cfg, symbol)
        .await
        .into_iter()
        .filter(|r| r.trading_day == n)
        .collect()
}

/// Run `bars-refetch` with `args` at the local time `now`: the outcome and the progress lines.
async fn refetch(cfg: &QuoteConfig, args: RefetchArgs, now: i64) -> (Outcome, Vec<String>) {
    let progress = Mutex::new(Vec::new());
    let out = bars_refetch(cfg, &args, &Clock::from_fn(move || now), &|line: &str| {
        progress.lock().unwrap().push(line.to_string())
    })
    .await
    .unwrap();
    (out, progress.into_inner().unwrap())
}

/// The six numbers of `symbol`'s line: changed, relabeled, inserted, kept, unavailable, failed.
fn counts(out: &Outcome, symbol: &str) -> Vec<String> {
    let line = out
        .lines
        .iter()
        .find(|l| l.split_whitespace().next() == Some(symbol))
        .unwrap_or_else(|| panic!("no line of {symbol}: {:#?}", out.lines));
    line.split_whitespace().skip(1).take(6).map(str::to_string).collect()
}

fn n(v: [&str; 6]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

fn yes() -> RefetchArgs {
    RefetchArgs {
        yes: true,
        ..RefetchArgs::default()
    }
}

fn dry_run() -> RefetchArgs {
    RefetchArgs {
        dry_run: true,
        ..RefetchArgs::default()
    }
}

/// After the close of 16 Nov: the range is 26 Oct (the oldest day the 800-bar windows hold
/// whole) to 16 Nov. 600519's Sina bars of 16 Nov become Tencent's (10 changed, 38 relabeled),
/// its Eastmoney bars of 13 Nov stay (one of them missing from the answer), its Tencent bars of
/// 12 Nov change only where they differ, the days without bars are inserted, and the Sina bars
/// of 23 Oct, before the range, stay. A symbol stored only before the range is asked for and
/// skipped; one stored before the source's window is not asked for. The dry run writes nothing;
/// the write is followed by a run that changes nothing, and by `--replace all`.
#[tokio::test]
async fn sina_bars_become_tencent_bars() {
    let (addr, stub) = serve().await;
    let dir = tempfile::tempdir().unwrap();
    let cfg = quote_config(dir.path(), addr);
    let now = sh(2026, 11, 16, 15, 30, 0);
    let source_now = sh(2026, 11, 16, 15, 16, 28);
    let missing = ends_of(day(11, 13))[5];
    stub.answer("sh600519", 200, body("sh600519", &window(source_now, 800, &[missing])));
    for code in ["sz000001", "sh600036"] {
        stub.answer(code, 200, body(code, &window(source_now, 800, &[])));
    }
    let mut rows = Vec::new();
    for (i, e) in ends_of(day(11, 16)).into_iter().enumerate() {
        rows.push(stored("600519", e, "sina", 2, if i < 10 { 3 } else { 0 }));
        rows.push(stored("000001", e, "sina", 2, 0));
    }
    for e in ends_of(day(11, 13)) {
        rows.push(stored("600519", e, "eastmoney", 1, 0));
    }
    for (i, e) in ends_of(day(11, 12)).into_iter().enumerate() {
        rows.push(stored("600519", e, "tencent", 1, if i < 2 { -1 } else { 0 }));
    }
    for e in ends_of(day(10, 23)) {
        rows.push(stored("600519", e, "sina", 1, 0));
        rows.push(stored("600036", e, "sina", 1, 0));
    }
    for e in ends_of(day(10, 20)) {
        rows.push(stored("601888", e, "sina", 1, 0));
    }
    seed(&cfg.database, rows).await;
    let before: Vec<Vec<BarRow>> = stored_all(&cfg, &["600519", "000001", "600036", "601888"]).await;

    // Without --dry-run or --yes: the symbols and their stored bars, nothing sent.
    let (out, progress) = refetch(&cfg, RefetchArgs::default(), now).await;
    assert_eq!(out.code, 2, "{:#?}", out.lines);
    assert!(
        out.lines[0].starts_with("bars-refetch mode=plan source=\"tencent:http://127.0.0.1:")
            && out.lines[0].contains(" replace=sina "),
        "{:#?}",
        out.lines
    );
    assert!(
        out.lines
            .contains(&"600519        192  eastmoney=48 sina=96 tencent=48".to_string()),
        "{:#?}",
        out.lines
    );
    assert!(
        out.lines
            .contains(&"# 3 symbols with stored bars from 20261023 on; nothing was sent".to_string()),
        "{:#?}",
        out.lines
    );
    assert!(progress.is_empty() && stub.asked().is_empty());

    // The dry run: every count, the largest differences, nothing written.
    let (out, progress) = refetch(&cfg, dry_run(), now).await;
    assert_eq!(out.code, 0, "{:#?}", out.lines);
    assert!(
        out.lines[0].starts_with("bars-refetch mode=dry-run ") && out.lines[0].ends_with(" from=20261026 to=20261116"),
        "{:#?}",
        out.lines
    );
    assert!(out.lines.contains(&"# from 20261026: the oldest trading day the answers hold whole (the source's 800-bar window starts 2026-10-23 10:50)".to_string()), "{:#?}", out.lines);
    assert!(
        out.lines.contains(
            &"# to 20261116: the newest trading day complete by the source's clock (2026-11-16 15:16:28)".to_string()
        ),
        "{:#?}",
        out.lines
    );
    assert_eq!(counts(&out, "600519"), n(["12", "38", "624", "93", "1", "0"]));
    assert_eq!(counts(&out, "000001"), n(["0", "48", "720", "0", "0", "0"]));
    assert_eq!(counts(&out, "600036"), n(["0", "0", "0", "0", "0", "0"]));
    assert!(
        out.lines
            .iter()
            .any(|l| l.starts_with("600036") && l.ends_with("skipped: no stored bars in the range")),
        "{:#?}",
        out.lines
    );
    assert_eq!(counts(&out, "total"), n(["12", "86", "1344", "93", "1", "0"]));
    assert!(
        out.lines
            .iter()
            .any(|l| l.starts_with("total") && l.ends_with("compared 2, skipped 1, failed 0")),
        "{:#?}",
        out.lines
    );
    let at = out
        .lines
        .iter()
        .position(|l| l == "largest price differences of the bars that would change (of 12):")
        .expect("the differences");
    let top: Vec<&String> = out.lines[at + 2..].iter().take_while(|l| l.starts_with("  ")).collect();
    assert_eq!(top.len(), 10, "{:#?}", out.lines);
    assert!(
        top.iter()
            .all(|l| l.contains(" high ") && l.ends_with("sina") && l.contains(" -")),
        "Sina's highs were 3 cents above: {top:#?}"
    );
    assert!(
        out.lines.last().unwrap().starts_with("# nothing written"),
        "{:#?}",
        out.lines
    );
    assert_eq!(
        stub.asked(),
        ["sz000001", "sh600036", "sh600519"],
        "601888 has no stored bars in the source's window"
    );
    assert_eq!(progress.len(), 3);
    assert!(
        progress
            .iter()
            .all(|l| l.contains(" outcome=ok http=200 ") && l.contains(" bars=800 complete=800 rejected=0 ")),
        "{progress:#?}"
    );
    assert!(
        progress[2].starts_with("bars-refetch: 3/3 600519 ")
            && progress[2].ends_with(" first=2026-10-23T10:50 last=2026-11-16T15:00"),
        "{progress:#?}"
    );
    assert_eq!(
        stored_all(&cfg, &["600519", "000001", "600036", "601888"]).await,
        before,
        "a dry run writes nothing"
    );

    // The write.
    let (out, _) = refetch(&cfg, yes(), now).await;
    assert_eq!(out.code, 0, "{:#?}", out.lines);
    assert!(out.lines[0].starts_with("bars-refetch mode=write "), "{:#?}", out.lines);
    assert_eq!(counts(&out, "600519"), n(["12", "38", "624", "93", "1", "0"]));
    assert_eq!(counts(&out, "total"), n(["12", "86", "1344", "93", "1", "0"]));
    assert!(
        !out.lines.iter().any(|l| l.starts_with("largest")),
        "the differences belong to the dry run"
    );
    let tencent = |r: &BarRow, rev: u32| {
        r.source == "tencent"
            && r.bar.rev == rev
            && r.bar.is_final
            && r.bar.high == truth(r.bar.bar_end_us)[1]
            && r.bar.volume == 12_340
    };
    let monday = stored_on(&cfg, "600519", day(11, 16)).await;
    assert_eq!(monday.len(), 48);
    assert!(
        monday
            .iter()
            .all(|r| tencent(r, 3) && r.updated_us == now && r.first_seen_us == r.bar.bar_end_us + 1),
        "rev + 1, first_seen_us kept: {:?}",
        monday[0]
    );
    let friday = stored_on(&cfg, "600519", day(11, 13)).await;
    assert!(
        friday.len() == 48 && friday.iter().all(|r| r.source == "eastmoney" && r.bar.rev == 1),
        "kept"
    );
    let thursday = stored_on(&cfg, "600519", day(11, 12)).await;
    assert!(
        thursday[..2].iter().all(|r| tencent(r, 2))
            && thursday[2..].iter().all(|r| tencent(r, 1) && r.updated_us != now),
        "only the two that differed"
    );
    let inserted = stored_on(&cfg, "600519", day(10, 26)).await;
    assert!(
        inserted.len() == 48
            && inserted
                .iter()
                .all(|r| tencent(r, 1) && r.first_seen_us == now && r.trading_day == 20261026),
        "inserted"
    );
    assert_eq!(stored_of(&cfg, "600519").await.len(), 4 * 48 + 624);
    assert_eq!(
        stored_on(&cfg, "600519", day(10, 23)).await,
        before[0]
            .iter()
            .filter(|r| r.trading_day == 20261023)
            .cloned()
            .collect::<Vec<_>>(),
        "before the range"
    );
    let other = stored_of(&cfg, "000001").await;
    assert!(
        other.len() == 768
            && other
                .iter()
                .filter(|r| r.trading_day == 20261116)
                .all(|r| tencent(r, 3))
    );
    assert_eq!(stored_of(&cfg, "600036").await, before[2]);
    assert_eq!(stored_of(&cfg, "601888").await, before[3]);

    // Again: nothing left to change.
    let (out, _) = refetch(&cfg, yes(), now).await;
    assert_eq!(out.code, 0, "{:#?}", out.lines);
    assert_eq!(counts(&out, "600519"), n(["0", "0", "0", "767", "1", "0"]));
    assert_eq!(counts(&out, "000001"), n(["0", "0", "0", "768", "0", "0"]));

    // Every other source: Eastmoney's bars of 13 Nov as well, for one symbol.
    let (out, _) = refetch(
        &cfg,
        RefetchArgs {
            replace: Some(Replace::All),
            symbols: vec!["600519".into()],
            ..yes()
        },
        now,
    )
    .await;
    assert_eq!(out.code, 0, "{:#?}", out.lines);
    assert_eq!(counts(&out, "600519"), n(["0", "47", "0", "720", "1", "0"]));
    let friday = stored_on(&cfg, "600519", day(11, 13)).await;
    assert_eq!(friday.iter().filter(|r| tencent(r, 2)).count(), 47);
    assert!(
        friday
            .iter()
            .any(|r| r.bar.bar_end_us == missing && r.source == "eastmoney"),
        "the bar the answer lacked stays"
    );
    assert_eq!(stub.asked().last().map(String::as_str), Some("sh600519"));
}

/// The stored bars of each of `symbols`.
async fn stored_all(cfg: &QuoteConfig, symbols: &[&str]) -> Vec<Vec<BarRow>> {
    let mut out = Vec::new();
    for s in symbols {
        out.push(stored_of(cfg, s).await);
    }
    out
}

/// A symbol whose request fails (an HTTP status, an unknown symbol, a timeout) is reported on its
/// line and the others are written; the exit code is 5.
#[tokio::test]
async fn failing_symbols_leave_the_others_done() {
    let (addr, stub) = serve().await;
    let dir = tempfile::tempdir().unwrap();
    let cfg = quote_config(dir.path(), addr);
    let now = sh(2026, 11, 16, 15, 30, 0);
    stub.answer(
        "sh600519",
        200,
        body("sh600519", &window(sh(2026, 11, 16, 15, 16, 28), 800, &[])),
    );
    stub.answer("sh601318", 502, "Bad Gateway".into());
    stub.answer(
        "sh600000",
        200,
        r#"{"code":0,"msg":"","data":{"sh600000":{"qt":{"sh600000":[]},"m5":[],"prec":"0"}}}"#.into(),
    );
    stub.answer("sh601111", 0, String::new());
    let mut rows = Vec::new();
    for e in ends_of(day(11, 16)) {
        for s in ["600519", "601318", "600000", "601111"] {
            rows.push(stored(s, e, "sina", 1, 0));
        }
    }
    seed(&cfg.database, rows).await;
    let (out, progress) = refetch(&cfg, yes(), now).await;
    assert_eq!(out.code, 5, "{:#?}", out.lines);
    assert_eq!(counts(&out, "600519"), n(["0", "48", "720", "0", "0", "0"]));
    for (symbol, why) in [
        ("600000", "unknown http=200"),
        ("601111", "anomaly kind=timeout http=0"),
        ("601318", "anomaly kind=status http=502 detail=\"Bad Gateway\""),
    ] {
        assert_eq!(counts(&out, symbol), n(["-", "-", "-", "-", "-", "1"]), "{symbol}");
        assert!(
            out.lines.iter().any(|l| l.starts_with(symbol) && l.contains(why)),
            "{symbol}: {:#?}",
            out.lines
        );
    }
    assert_eq!(counts(&out, "total"), n(["0", "48", "720", "0", "0", "3"]));
    assert!(
        out.lines
            .iter()
            .any(|l| l.starts_with("total") && l.ends_with("written 1, skipped 0, failed 3")),
        "{:#?}",
        out.lines
    );
    assert_eq!(progress.len(), 4, "one line per request: {progress:#?}");
    assert!(stored_of(&cfg, "600519").await.iter().all(|r| r.source == "tencent"));
    for s in ["601318", "600000", "601111"] {
        assert!(
            stored_of(&cfg, s)
                .await
                .iter()
                .all(|r| r.source == "sina" && r.bar.rev == 1),
            "{s}"
        );
    }
}

/// Nothing is sent while the service runs, with bad arguments, while bars wait in the MySQL
/// buffer, or while the MySQL primary is unreachable.
#[tokio::test]
async fn refusals_send_nothing() {
    let (addr, stub) = serve().await;
    let dir = tempfile::tempdir().unwrap();
    let cfg = quote_config(dir.path(), addr);
    let now = sh(2026, 11, 16, 15, 30, 0);
    let row = stored("600519", ends_of(day(11, 16))[0], "sina", 1, 0);
    seed(&cfg.database, vec![row.clone()]).await;
    // A running service: its admin address is in use.
    let busy = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut running = cfg.clone();
    running.admin.bind = busy.local_addr().unwrap().to_string();
    let (out, _) = refetch(&running, yes(), now).await;
    assert_eq!(out.code, 4, "{:#?}", out.lines);
    assert!(
        out.lines[0].contains("is in use: stop kunlun-quote first"),
        "{:#?}",
        out.lines
    );
    // Arguments that exclude each other.
    let err = bars_refetch(
        &cfg,
        &RefetchArgs {
            dry_run: true,
            yes: true,
            ..RefetchArgs::default()
        },
        &Clock::from_fn(move || now),
        &|_: &str| {},
    )
    .await
    .unwrap_err();
    assert_eq!(err.exit_code(), 2);
    // MySQL unreachable, its buffer holding a bar.
    let mut mysql = cfg.clone();
    let db = &mut mysql.database;
    db.backend = DbBackend::MySql;
    db.port = 1;
    db.password = Password::new("x");
    db.acquire_timeout_ms = 500;
    db.buffer.path = dir.path().join("buffer.sqlite3");
    let buffer = kunlun_quote::config::DatabaseConfig {
        backend: DbBackend::Sqlite,
        sqlite_path: db.buffer.path.clone(),
        ..cfg.database.clone()
    };
    seed(&buffer, vec![row]).await;
    let err = bars_refetch(&mysql, &yes(), &Clock::from_fn(move || now), &|_: &str| {})
        .await
        .unwrap_err();
    assert_eq!(err.exit_code(), 6);
    assert!(
        err.to_string().contains(
            "holds 1 bars MySQL does not have yet: start kunlun-quote once so that it replays the buffer into MySQL"
        ),
        "{err}"
    );
    // Without a buffer: the unreachable primary.
    mysql.database.buffer.path = dir.path().join("none.sqlite3");
    let err = bars_refetch(&mysql, &dry_run(), &Clock::from_fn(move || now), &|_: &str| {})
        .await
        .unwrap_err();
    assert_eq!(err.exit_code(), 6);
    assert!(
        err.to_string().starts_with("database error: primary unreachable: "),
        "{err}"
    );
    assert!(stub.asked().is_empty());
}

/// During the session of 16 Nov the day is not over: the range ends on 13 Nov and starts on
/// 23 Oct, which the window holds whole; the bars of 16 Nov stay for the service. A given range
/// takes the captured answer of three bars; without `--from`, three bars give no range.
#[tokio::test]
async fn the_range_comes_from_the_answers_unless_given() {
    let (addr, stub) = serve().await;
    let dir = tempfile::tempdir().unwrap();
    let cfg = quote_config(dir.path(), addr);
    stub.date(AT_TEN);
    stub.answer(
        "sh600519",
        200,
        body("sh600519", &window(sh(2026, 11, 16, 10, 0, 0), 800, &[])),
    );
    let mut rows = Vec::new();
    for e in ends_of(day(10, 23)).into_iter().chain(ends_of(day(10, 22))) {
        rows.push(stored("600519", e, "sina", 1, 0));
    }
    let today = ends_of(day(11, 16))[0];
    rows.push(stored("600519", today, "sina", 1, 0));
    seed(&cfg.database, rows).await;
    let now = sh(2026, 11, 16, 10, 0, 5);
    let (out, progress) = refetch(&cfg, yes(), now).await;
    assert_eq!(out.code, 0, "{:#?}", out.lines);
    assert!(out.lines[0].ends_with(" from=20261023 to=20261113"), "{:#?}", out.lines);
    assert!(
        out.lines.contains(
            &"# to 20261113: the newest trading day complete by the source's clock (2026-11-16 10:00:00)".to_string()
        ),
        "{:#?}",
        out.lines
    );
    assert_eq!(counts(&out, "600519"), n(["0", "48", "720", "0", "0", "0"]));
    assert!(
        progress[0].contains(" bars=800 complete=799 "),
        "the 10:00 bar is forming: {progress:#?}"
    );
    let rows = stored_of(&cfg, "600519").await;
    assert!(rows
        .iter()
        .filter(|r| r.trading_day == 20261023)
        .all(|r| r.source == "tencent" && r.bar.rev == 2));
    assert!(
        rows.iter()
            .filter(|r| r.trading_day == 20261022)
            .all(|r| r.source == "sina" && r.bar.rev == 1),
        "the day the window starts inside"
    );
    assert!(
        rows.iter()
            .any(|r| r.bar.bar_end_us == today && r.source == "sina" && r.bar.rev == 1),
        "the current day"
    );

    // A given range with the answer recorded after the close: three bars of 16 Nov.
    stub.date(AFTER_CLOSE);
    stub.answer("sh600519", 200, TX_600519.into());
    seed(
        &cfg.database,
        ends_of(day(11, 16))
            .into_iter()
            .map(|e| stored("600519", e, "sina", 1, 0))
            .collect(),
    )
    .await;
    let after = sh(2026, 11, 16, 15, 30, 0);
    let given = RefetchArgs {
        from: Some(20261116),
        to: Some(20261116),
        ..dry_run()
    };
    let (out, _) = refetch(&cfg, given.clone(), after).await;
    assert_eq!(out.code, 0, "{:#?}", out.lines);
    assert!(
        out.lines.contains(&"# from 20261116: --from".to_string())
            && out.lines.contains(&"# to 20261116: --to".to_string()),
        "{:#?}",
        out.lines
    );
    assert_eq!(counts(&out, "600519"), n(["3", "0", "0", "0", "45", "0"]));
    assert!(
        out.lines
            .contains(&"largest price differences of the bars that would change (of 3):".to_string()),
        "{:#?}",
        out.lines
    );
    // Three bars hold no whole day: without --from there is no range.
    for args in [RefetchArgs { from: None, ..given }, dry_run()] {
        let (out, _) = refetch(&cfg, args, after).await;
        assert_eq!(out.code, 5, "{:#?}", out.lines);
        assert!(
            out.lines.contains(
                &"# the answers hold no whole trading day to tell the range from; give --from and --to".to_string()
            ),
            "{:#?}",
            out.lines
        );
    }
}

/// The statements `bars-refetch` adds, and a rewrite with the next revision in a transaction, in
/// MySQL's dialect. Skipped by default; see `tests/mysql.rs` for `KUNLUN_QUOTE_TEST_MYSQL_URL`.
#[tokio::test]
#[ignore = "needs a MySQL server; set KUNLUN_QUOTE_TEST_MYSQL_URL and pass --include-ignored"]
async fn mysql_reads_and_rewrites() {
    let Ok(url) = std::env::var("KUNLUN_QUOTE_TEST_MYSQL_URL") else {
        eprintln!("KUNLUN_QUOTE_TEST_MYSQL_URL is not set; skipping");
        return;
    };
    let target = DbTarget::from_url(&url).expect("valid MySQL URL").with_names(&QUOTE_DB);
    let db = DbPool::open(&target, &kunlun_db::DatabaseConfig::default())
        .await
        .unwrap();
    let status = kunlun_db::migrate::prepare(db.pool(), DbBackend::MySql, &schema::schema("_quote_migrations"), true)
        .await
        .unwrap();
    assert!(status.is_current(), "{}", status.summary());
    sqlx::query("DELETE FROM quote_cna_bar")
        .execute(db.pool())
        .await
        .unwrap();
    let d = db.dialect();
    let ends = ends_of(day(11, 16));
    let mut c = db.pool().acquire().await.unwrap();
    for e in &ends[..3] {
        sql::upsert_bar(&mut c, d, &stored("600519", *e, "sina", 2, 3))
            .await
            .unwrap();
    }
    sql::upsert_bar(&mut c, d, &stored("000001", ends_of(day(10, 23))[0], "sina", 1, 0))
        .await
        .unwrap();
    assert_eq!(
        sql::bar_symbols_of_days(&mut c, 300, 20261026, 20261116).await.unwrap(),
        ["600519"]
    );
    assert_eq!(
        sql::bar_symbols_of_days(&mut c, 300, 20261023, 20261116).await.unwrap(),
        ["000001", "600519"]
    );
    assert_eq!(
        sql::bars_of_days(&mut c, "600519", 300, 20261116, 20261116)
            .await
            .unwrap()
            .len(),
        3
    );
    drop(c);
    let mut tx = db.pool().begin().await.unwrap();
    let old = sql::bars_of_days(&mut tx, "600519", 300, 20261116, 20261116)
        .await
        .unwrap();
    let new = BarRow {
        bar: CnaBar {
            rev: old[0].bar.rev + 1,
            high: truth(ends[0])[1].clone(),
            ..old[0].bar.clone()
        },
        source: "tencent".into(),
        first_seen_us: 1,
        updated_us: 9,
        ..old[0].clone()
    };
    sql::upsert_bar(&mut tx, d, &new).await.unwrap();
    tx.commit().await.unwrap();
    let mut c = db.pool().acquire().await.unwrap();
    let back = sql::bars_of_days(&mut c, "600519", 300, 20261116, 20261116)
        .await
        .unwrap();
    assert_eq!(
        (
            back[0].bar.rev,
            back[0].source.as_str(),
            back[0].bar.high.as_str(),
            back[0].first_seen_us,
            back[0].updated_us
        ),
        (3, "tencent", truth(ends[0])[1].as_str(), old[0].first_seen_us, 9)
    );
    assert_eq!(back[1], old[1]);
    sqlx::query("DELETE FROM quote_cna_bar").execute(&mut *c).await.unwrap();
    drop(c);
    db.close().await;
}
