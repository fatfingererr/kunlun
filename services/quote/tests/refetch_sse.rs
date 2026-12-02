//! `kunlun-quote bars-refetch --source sse` against a local stub of the SSE's 5-minute bar
//! endpoint (and of Tencent's, for the vendor side) and a SQLite store: the Shanghai symbols'
//! bars become the exchange's (changed and relabeled counted apart, every vendor source replaced
//! by default, the exchange's own bars kept), Shenzhen symbols are listed as not served and cause
//! no request, a second run changes nothing, and a vendor refetch keeps the exchange's bars unless
//! `--replace` names `sse`. The depth of a request follows `--bars`, `--from` and the source's
//! limit. Unknown and failing Shanghai symbols are reported beside the written ones.

mod common;

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, Mutex};

use chrono::{Datelike, NaiveDate, TimeZone};
use common::*;
use kunlun_common::market::MarketParams;
use kunlun_common::quote::cna::CnaBar;
use kunlun_db::pool::DbPool;
use kunlun_db::DbTarget;
use kunlun_quote::config::{QuoteConfig, SourceKind};
use kunlun_quote::core::clock::Clock;
use kunlun_quote::markets::cna::schedule::{bar_ends, fetch_windows};
use kunlun_quote::metrics::QuoteMetrics;
use kunlun_quote::store::cli::Outcome;
#[cfg(feature = "cn-vendor-sources")]
use kunlun_quote::store::refetch::Replace;
use kunlun_quote::store::refetch::{bars_refetch, RefetchArgs};
use kunlun_quote::store::rows::BarRow;
use kunlun_quote::store::{sql, Store};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// `Date` of an answer after the close of Monday 2026-11-16 (15:16:28 in Shanghai).
const AFTER_CLOSE: &str = "Mon, 16 Nov 2026 07:16:28 GMT";
/// nginx's page for a code the exchange does not know.
const NOT_FOUND: &str = include_str!("fixtures/sse/unknown_699999.html");

/// The stub: the bar ends each code holds (`600519` for the SSE, `sh600519` for Tencent), fixed
/// answers (status, body) per code, and the codes asked for with the bars asked for, in order.
#[derive(Clone, Default)]
struct Stub {
    ends: Arc<Mutex<HashMap<String, Vec<i64>>>>,
    fixed: Arc<Mutex<HashMap<String, (u16, String)>>>,
    asked: Arc<Mutex<Vec<(String, u32)>>>,
}

impl Stub {
    fn holds(&self, code: &str, ends: Vec<i64>) {
        self.ends.lock().unwrap().insert(code.into(), ends);
    }

    fn answer(&self, code: &str, status: u16, body: &str) {
        self.fixed.lock().unwrap().insert(code.into(), (status, body.into()));
    }

    fn asked(&self) -> Vec<(String, u32)> {
        self.asked.lock().unwrap().clone()
    }

    fn clear(&self) {
        self.asked.lock().unwrap().clear();
    }
}

fn local(us: i64) -> chrono::NaiveDateTime {
    chrono::DateTime::from_timestamp_micros(us)
        .unwrap()
        .with_timezone(&tz())
        .naive_local()
}

/// The exchange's prices of the bar ending at `end` in cents: open, high, low, close.
fn cents(end: i64) -> [i64; 4] {
    let c = 1_000 + (end / P).rem_euclid(50);
    [c, c + 2, c - 1, c + 1]
}

/// `cents` as a price with `decimals` decimals.
fn price(cents: i64, decimals: usize) -> String {
    format!("{}.{:02}{}", cents / 100, cents % 100, "0".repeat(decimals - 2))
}

/// The SSE's answer for `code` with the bars ending at `ends`: four decimals, volume in shares.
fn sse_body(code: &str, ends: &[i64]) -> String {
    let rows: Vec<String> = ends
        .iter()
        .map(|e| {
            let [o, h, l, c] = cents(*e);
            format!(
                "[{},{},{},{},{},12340,1234567]",
                local(*e).format("%Y%m%d%H%M%S"),
                price(o, 4),
                price(h, 4),
                price(l, 4),
                price(c, 4)
            )
        })
        .collect();
    format!(
        r#"{{"code":"{code}","total":12000,"begin":{},"end":12000,"kline":[{}]}}"#,
        12_000 - ends.len(),
        rows.join(",")
    )
}

/// Tencent's answer for `code` with the bars ending at `ends`: the exchange's prices but the high
/// one cent higher.
fn tencent_body(code: &str, ends: &[i64]) -> String {
    let rows: Vec<String> = ends
        .iter()
        .map(|e| {
            let [o, h, l, c] = cents(*e);
            format!(
                r#"["{}","{}","{}","{}","{}","123.40",{{}},"0.10"]"#,
                local(*e).format("%Y%m%d%H%M"),
                price(o, 2),
                price(c, 2),
                price(h + 1, 2),
                price(l, 2)
            )
        })
        .collect();
    format!(
        r#"{{"code":0,"msg":"","data":{{"{code}":{{"qt":{{"{code}":["1","name"]}},"m5":[{}],"prec":"10.00"}}}}}}"#,
        rows.join(",")
    )
}

/// Start the stub; returns its address.
async fn serve() -> (SocketAddr, Stub) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let stub = Stub::default();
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
                // SSE: /v1/sh1/mink/600519?begin=-49&end=-1&...; Tencent: ...?param=sh600519,m5,,800
                let (code, n, sse) = match path.split_once("/mink/") {
                    Some((_, rest)) => {
                        let (code, query) = rest.split_once('?').unwrap_or((rest, ""));
                        let begin: u32 = query
                            .split('&')
                            .find_map(|kv| kv.strip_prefix("begin=-"))
                            .and_then(|v| v.parse().ok())
                            .unwrap_or(0);
                        (code.to_string(), begin.saturating_sub(1), true)
                    }
                    None => {
                        let param = path.split("param=").nth(1).unwrap_or_default();
                        let code: String = param.chars().take(8).collect();
                        (
                            code,
                            param.rsplit(",,").next().and_then(|v| v.parse().ok()).unwrap_or(0),
                            false,
                        )
                    }
                };
                s.asked.lock().unwrap().push((code.clone(), n));
                let fixed = s.fixed.lock().unwrap().get(&code).cloned();
                let (status, body) = match fixed {
                    Some(f) => f,
                    None => {
                        let all = s.ends.lock().unwrap().get(&code).cloned().unwrap_or_default();
                        let newest = &all[all.len().saturating_sub(usize::try_from(n).unwrap())..];
                        (
                            200,
                            if sse {
                                sse_body(&code, newest)
                            } else {
                                tencent_body(&code, newest)
                            },
                        )
                    }
                };
                let resp = format!(
                    "HTTP/1.1 {status} X\r\nServer: nginx\r\nDate: {AFTER_CLOSE}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            });
        }
    });
    (addr, stub)
}

/// The test configuration with both endpoints on the stub and a short history timeout.
fn quote_config(dir: &Path, addr: SocketAddr) -> QuoteConfig {
    let mut cfg = config(dir);
    cfg.markets.cna.source.sse.base_url = format!("http://{addr}/v1/sh1/mink");
    cfg.markets.cna.source.tencent.base_url = format!("http://{addr}/appstock/app/kline/mkline");
    cfg.markets.cna.source.history_timeout_ms = 2_000;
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

/// The bar ends of the weekdays from `from` to `to`, oldest first.
fn days(from: NaiveDate, to: NaiveDate) -> Vec<i64> {
    let mut out = Vec::new();
    let mut d = from;
    while d <= to {
        if d.weekday().number_from_monday() <= 5 {
            out.extend(ends_of(d));
        }
        d = d.succ_opt().unwrap();
    }
    out
}

/// A stored bar of `symbol` ending at `end`, given by `source` at revision `rev`: the exchange's
/// values with the high moved by `off` cents.
fn stored(symbol: &str, end: i64, source: &str, rev: u32, off: i64) -> BarRow {
    let [o, h, l, c] = cents(end);
    BarRow {
        symbol: symbol.into(),
        period_s: 300,
        trading_day: local(end).format("%Y%m%d").to_string().parse().unwrap(),
        bar: CnaBar {
            bar_end_us: end,
            open: price(o, 2),
            high: price(h + off, 2),
            low: price(l, 2),
            close: price(c, 2),
            volume: 12_340,
            is_final: true,
            rev,
        },
        source: source.into(),
        first_seen_us: end + 1,
        updated_us: end + 2,
    }
}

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

async fn refetch(cfg: &QuoteConfig, args: RefetchArgs, now: i64) -> (Outcome, Vec<String>) {
    let progress = Mutex::new(Vec::new());
    let out = bars_refetch(cfg, &args, &Clock::from_fn(move || now), &|line: &str| {
        progress.lock().unwrap().push(line.to_string())
    })
    .await
    .unwrap();
    (out, progress.into_inner().unwrap())
}

/// The error of a refetch that cannot run.
async fn refetch_error(cfg: &QuoteConfig, args: RefetchArgs, now: i64) -> String {
    match bars_refetch(cfg, &args, &Clock::from_fn(move || now), &|_: &str| {}).await {
        Ok(out) => panic!("expected an error, got {:#?}", out.lines),
        Err(e) => e.to_string(),
    }
}

/// The six numbers of `symbol`'s line.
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

fn sse(from: u32, to: u32) -> RefetchArgs {
    RefetchArgs {
        source: Some(SourceKind::Sse),
        from: Some(from),
        to: Some(to),
        ..RefetchArgs::default()
    }
}

/// Without `--source` the primary source of the configuration is asked; the `file` primary of
/// the templates is no HTTP source, so the command asks for `--source` and sends nothing.
#[tokio::test]
async fn without_source_a_file_primary_asks_for_one() {
    let (addr, stub) = serve().await;
    let dir = tempfile::tempdir().unwrap();
    let cfg = quote_config(dir.path(), addr);
    assert_eq!(cfg.markets.cna.source.kind, SourceKind::File);
    let now = sh(2026, 11, 16, 15, 30, 0);
    for args in [
        RefetchArgs::default(),
        RefetchArgs {
            dry_run: true,
            ..RefetchArgs::default()
        },
    ] {
        let err = refetch_error(&cfg, args, now).await;
        assert!(
            err.contains("needs --source") && err.contains("kind = \"file\""),
            "{err}"
        );
    }
    assert!(stub.asked().is_empty(), "nothing was sent");
    // Named, the exchange source runs (a dry run of an empty store: nothing to do).
    seed(&cfg.database, Vec::new()).await;
    let (out, _) = refetch(
        &cfg,
        RefetchArgs {
            dry_run: true,
            ..sse(20261112, 20261116)
        },
        now,
    )
    .await;
    assert_eq!(out.code, 0, "{:#?}", out.lines);
    assert!(
        out.lines[0].starts_with("bars-refetch mode=dry-run source=\"sse:"),
        "{:#?}",
        out.lines
    );
}

/// After the close of 16 Nov, 12 to 16 Nov from the exchange: 600519's Tencent bars of 16 Nov
/// become the exchange's (10 changed, 38 relabeled), its Eastmoney bars of 13 Nov are relabeled
/// (every vendor source is replaced by default), its exchange bars of 12 Nov are kept; the STAR
/// share's Sina bars are relabeled; the Shenzhen share is listed as not served and never asked
/// for. A second run changes nothing. A Tencent refetch keeps the exchange's bars, even with
/// `all`, and only `--replace sse` would change them.
#[tokio::test]
async fn the_exchange_rewrites_shanghai_bars_and_skips_the_others() {
    let (addr, stub) = serve().await;
    let dir = tempfile::tempdir().unwrap();
    let cfg = quote_config(dir.path(), addr);
    let now = sh(2026, 11, 16, 15, 30, 0);
    let held = days(day(11, 12), day(11, 16));
    assert_eq!(held.len(), 144);
    stub.holds("600519", held.clone());
    stub.holds("688981", ends_of(day(11, 16)));
    stub.holds("sh600519", held.clone());
    let mut rows = Vec::new();
    for (i, e) in ends_of(day(11, 16)).into_iter().enumerate() {
        rows.push(stored("600519", e, "tencent", 1, if i < 10 { 1 } else { 0 }));
        rows.push(stored("688981", e, "sina", 1, 0));
        rows.push(stored("000001", e, "tencent", 1, 0));
    }
    for e in ends_of(day(11, 13)) {
        rows.push(stored("600519", e, "eastmoney", 1, 0));
    }
    for e in ends_of(day(11, 12)) {
        rows.push(stored("600519", e, "sse", 1, 0));
    }
    seed(&cfg.database, rows).await;
    let before = (
        stored_of(&cfg, "600519").await,
        stored_of(&cfg, "688981").await,
        stored_of(&cfg, "000001").await,
    );

    // The plan: the Shenzhen share marked, the depth from --from (three days and one more).
    let (out, progress) = refetch(&cfg, sse(20261112, 20261116), now).await;
    assert_eq!(out.code, 2, "{:#?}", out.lines);
    assert!(
        out.lines[0].starts_with("bars-refetch mode=plan source=\"sse:http://127.0.0.1:"),
        "{:#?}",
        out.lines
    );
    assert!(
        out.lines[0].contains(" replace=tencent,eastmoney,sina,file,scripted bars=192 "),
        "{:#?}",
        out.lines
    );
    assert!(
        out.lines
            .contains(&"000001         48  tencent=48  (skipped (not served))".to_string()),
        "{:#?}",
        out.lines
    );
    assert!(
        out.lines
            .contains(&"600519        144  eastmoney=48 sse=48 tencent=48".to_string()),
        "{:#?}",
        out.lines
    );
    assert!(
        out.lines.contains(
            &"# 3 symbols with stored bars from 20261112 on (1 not served by sse: no request); nothing was sent"
                .to_string()
        ),
        "{:#?}",
        out.lines
    );
    assert!(progress.is_empty() && stub.asked().is_empty());

    // The dry run.
    let (out, progress) = refetch(
        &cfg,
        RefetchArgs {
            dry_run: true,
            ..sse(20261112, 20261116)
        },
        now,
    )
    .await;
    assert_eq!(out.code, 0, "{:#?}", out.lines);
    assert_eq!(
        stub.asked(),
        [("600519".to_string(), 192), ("688981".to_string(), 192)],
        "one request per Shanghai symbol, none for 000001"
    );
    assert_eq!(
        progress[0],
        "bars-refetch: 1/3 000001 skipped (not served): sse does not serve szse"
    );
    assert!(
        progress[1].starts_with("bars-refetch: 2/3 600519 outcome=ok http=200 ")
            && progress[1].contains(" bars=144 complete=144 rejected=0 "),
        "{progress:#?}"
    );
    assert_eq!(counts(&out, "600519"), n(["10", "86", "0", "48", "0", "0"]));
    assert_eq!(counts(&out, "688981"), n(["0", "48", "0", "0", "0", "0"]));
    assert_eq!(counts(&out, "000001"), n(["0", "0", "0", "0", "0", "0"]));
    assert!(
        out.lines
            .iter()
            .any(|l| l.starts_with("000001") && l.ends_with("skipped (not served)")),
        "{:#?}",
        out.lines
    );
    assert_eq!(counts(&out, "total"), n(["10", "134", "0", "48", "0", "0"]));
    assert!(
        out.lines
            .iter()
            .any(|l| l.starts_with("total") && l.ends_with("compared 2, skipped 1, failed 0")),
        "{:#?}",
        out.lines
    );
    assert!(
        out.lines
            .contains(&"largest price differences of the bars that would change (of 10):".to_string()),
        "{:#?}",
        out.lines
    );
    assert_eq!(
        (
            stored_of(&cfg, "600519").await,
            stored_of(&cfg, "688981").await,
            stored_of(&cfg, "000001").await
        ),
        before.clone(),
        "a dry run writes nothing"
    );

    // The write: the exchange's name and the next revision; the exchange's own bars and the
    // Shenzhen share untouched.
    let (out, _) = refetch(
        &cfg,
        RefetchArgs {
            yes: true,
            ..sse(20261112, 20261116)
        },
        now,
    )
    .await;
    assert_eq!(out.code, 0, "{:#?}", out.lines);
    assert_eq!(counts(&out, "total"), n(["10", "134", "0", "48", "0", "0"]));
    let rows = stored_of(&cfg, "600519").await;
    assert_eq!(rows.len(), 144);
    for r in &rows {
        let rev = if r.trading_day == 20261112 { 1 } else { 2 };
        assert!(
            r.source == "sse" && r.bar.rev == rev && r.bar.high == price(cents(r.bar.bar_end_us)[1], 2),
            "{r:?}"
        );
    }
    assert!(stored_of(&cfg, "688981").await.iter().all(|r| r.source == "sse"
        && r.bar.rev == 2
        && r.updated_us == now
        && r.first_seen_us == r.bar.bar_end_us + 1));
    assert_eq!(
        stored_of(&cfg, "000001").await,
        before.2,
        "Shenzhen keeps the chain's bars"
    );

    // Again: nothing left to change.
    stub.clear();
    let (out, _) = refetch(
        &cfg,
        RefetchArgs {
            yes: true,
            ..sse(20261112, 20261116)
        },
        now,
    )
    .await;
    assert_eq!(out.code, 0, "{:#?}", out.lines);
    assert_eq!(counts(&out, "600519"), n(["0", "0", "0", "144", "0", "0"]));
    assert_eq!(counts(&out, "688981"), n(["0", "0", "0", "48", "0", "0"]));

    // A vendor refetch keeps the exchange's bars, `all` included; only `--replace sse` takes them
    // (the vendor source: cargo feature cn-vendor-sources).
    #[cfg(feature = "cn-vendor-sources")]
    {
        let tencent = |replace: Option<Replace>| RefetchArgs {
            source: Some(SourceKind::Tencent),
            from: Some(20261112),
            to: Some(20261116),
            symbols: vec!["600519".into()],
            replace,
            dry_run: true,
            ..RefetchArgs::default()
        };
        for replace in [None, Some(Replace::All)] {
            let (out, _) = refetch(&cfg, tencent(replace.clone()), now).await;
            assert_eq!(out.code, 0, "{:#?}", out.lines);
            assert_eq!(
                counts(&out, "600519"),
                n(["0", "0", "0", "144", "0", "0"]),
                "{replace:?}"
            );
        }
        let (out, _) = refetch(&cfg, tencent(Some(Replace::parse("sse").unwrap())), now).await;
        assert_eq!(
            counts(&out, "600519"),
            n(["144", "0", "0", "0", "0", "0"]),
            "Tencent's highs differ by a cent"
        );
        assert_eq!(stub.asked().last(), Some(&("sh600519".to_string(), 192)));
    }
    #[cfg(not(feature = "cn-vendor-sources"))]
    {
        let args = RefetchArgs {
            source: Some(SourceKind::Tencent),
            symbols: vec!["600519".into()],
            dry_run: true,
            ..RefetchArgs::default()
        };
        let err = refetch_error(&cfg, args, now).await;
        assert!(
            err.contains("cn-vendor-sources"),
            "a vendor source names the feature it needs: {err}"
        );
    }
}

/// The depth of a request: 800 without `--bars` and `--from` (the source serves more), `--bars`
/// within the source's 11999, and with `--from` the trading days from it on plus one.
#[tokio::test]
async fn the_depth_follows_bars_from_and_the_limit() {
    let (addr, stub) = serve().await;
    let dir = tempfile::tempdir().unwrap();
    let cfg = quote_config(dir.path(), addr);
    let now = sh(2026, 11, 16, 15, 30, 0);
    stub.holds("600519", days(day(11, 12), day(11, 16)));
    seed(
        &cfg.database,
        ends_of(day(11, 16))
            .into_iter()
            .map(|e| stored("600519", e, "tencent", 1, 0))
            .collect(),
    )
    .await;
    let dry = |bars: Option<u32>, from: Option<u32>| RefetchArgs {
        source: Some(SourceKind::Sse),
        bars,
        from,
        symbols: vec!["600519".into()],
        dry_run: true,
        ..RefetchArgs::default()
    };
    for (bars, from, asked) in [
        (None, None, 800),
        (Some(2_400), None, 2_400),
        (Some(20_000), None, 11_999),
        (None, Some(20261113), 144),
        (Some(10), Some(20261113), 10),
    ] {
        stub.clear();
        let (out, _) = refetch(&cfg, dry(bars, from), now).await;
        assert!(
            out.lines[0].contains(&format!(" bars={asked} ")),
            "{bars:?} {from:?}: {:#?}",
            out.lines
        );
        assert_eq!(stub.asked(), [("600519".to_string(), asked)], "{bars:?} {from:?}");
    }
    // Without --from the range comes from the answer: it held less than asked, so the oldest
    // whole day of it.
    stub.clear();
    let (out, _) = refetch(&cfg, dry(None, None), now).await;
    assert_eq!(out.code, 0, "{:#?}", out.lines);
    assert!(out.lines[0].ends_with(" from=20261112 to=20261116"), "{:#?}", out.lines);
    assert_eq!(counts(&out, "600519"), n(["0", "48", "96", "0", "0", "0"]));
}

/// A Shanghai code the exchange does not know (404) and one that fails (502) are reported; the
/// others are written; the exit code is 5. Only Shenzhen symbols: nothing to do, exit 0.
#[tokio::test]
async fn unknown_and_failing_codes_beside_written_ones() {
    let (addr, stub) = serve().await;
    let dir = tempfile::tempdir().unwrap();
    let cfg = quote_config(dir.path(), addr);
    let now = sh(2026, 11, 16, 15, 30, 0);
    stub.holds("600519", ends_of(day(11, 16)));
    stub.answer("600998", 404, NOT_FOUND);
    stub.answer("601318", 502, "<html>502 Bad Gateway</html>");
    let mut rows = Vec::new();
    for e in ends_of(day(11, 16)) {
        for s in ["600519", "600998", "601318"] {
            rows.push(stored(s, e, "tencent", 1, 0));
        }
    }
    seed(&cfg.database, rows).await;
    let (out, _) = refetch(
        &cfg,
        RefetchArgs {
            yes: true,
            ..sse(20261116, 20261116)
        },
        now,
    )
    .await;
    assert_eq!(out.code, 5, "{:#?}", out.lines);
    assert_eq!(counts(&out, "600519"), n(["0", "48", "0", "0", "0", "0"]));
    for (symbol, why) in [
        ("600998", "unknown http=404: the source does not know the symbol"),
        ("601318", "anomaly kind=status http=502"),
    ] {
        assert_eq!(counts(&out, symbol), n(["-", "-", "-", "-", "-", "1"]), "{symbol}");
        assert!(
            out.lines.iter().any(|l| l.starts_with(symbol) && l.contains(why)),
            "{symbol}: {:#?}",
            out.lines
        );
    }
    assert!(stored_of(&cfg, "600998").await.iter().all(|r| r.source == "tencent"));
    // Only Shenzhen symbols: no request, nothing to do.
    let dir2 = tempfile::tempdir().unwrap();
    let cfg2 = quote_config(dir2.path(), addr);
    seed(
        &cfg2.database,
        ends_of(day(11, 16))
            .into_iter()
            .map(|e| stored("000001", e, "tencent", 1, 0))
            .collect(),
    )
    .await;
    stub.clear();
    let (out, _) = refetch(
        &cfg2,
        RefetchArgs {
            dry_run: true,
            ..sse(20261116, 20261116)
        },
        now,
    )
    .await;
    assert_eq!(out.code, 0, "{:#?}", out.lines);
    assert!(
        out.lines
            .contains(&"# sse serves none of these symbols: nothing to do".to_string()),
        "{:#?}",
        out.lines
    );
    assert!(stub.asked().is_empty());
}
