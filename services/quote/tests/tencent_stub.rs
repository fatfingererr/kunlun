//! The Tencent adapter against a local stub HTTP server that answers like the endpoint (and like
//! it does when it fails), then the service with the chain Tencent, Eastmoney, Sina built from its
//! configuration, all three on the stub: a request Tencent and Eastmoney fail goes on to Sina in
//! the same slot, its bars are pushed under Sina's name, the fetch log has a row per source, and
//! the probe asks every source of the chain.

mod common;

use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use common::*;
use kunlun_common::market::Exchange;
use kunlun_common::quote::sub::{ControlOp, MarketEvent};
use kunlun_quote::config::{SourceConfig, SourceKind, TencentEndpoint};
use kunlun_quote::core::clock::Clock;
use kunlun_quote::markets::cna::source::scripted::ScriptedBars;
use kunlun_quote::markets::cna::source::tencent::TencentKline;
use kunlun_quote::markets::cna::source::{AnomalyKind, BarFetch, CnaBarSource, FetchOutcome};
use kunlun_quote::probe::probe;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const TX_600519: &str = include_str!("fixtures/tencent/sh600519_3.json");
const TX_STAR: &str = include_str!("fixtures/tencent/sh688981_2.json");
const TX_UNKNOWN: &str = include_str!("fixtures/tencent/unknown_sh699999.json");
const SINA_0936: &str = include_str!("fixtures/sina/sh600000_0936.json");
const BLOCK: [u16; 3] = [403, 429, 456];

/// What the stub answers: Tencent by `param`, Eastmoney by `secid`, Sina by `symbol`; with the
/// `Date` of the answer.
fn answer(path: &str) -> Option<(u16, String, &'static str)> {
    const TX_DATE: &str = "Mon, 16 Nov 2026 07:16:28 GMT";
    const DATE: &str = "Mon, 02 Nov 2026 01:36:40 GMT";
    let a = |s: u16, b: &str, d: &'static str| Some((s, b.to_string(), d));
    if let Some(param) = path.split("param=").nth(1) {
        let code: String = param.chars().take(8).collect();
        return match code.as_str() {
            "sh600519" => a(200, TX_600519, TX_DATE),
            "sh688981" => a(200, TX_STAR, TX_DATE),
            "sh699999" => a(200, TX_UNKNOWN, TX_DATE),
            "sz000001" => a(
                200,
                r#"{"code":0,"msg":"","data":{"sz000001":{"qt":{"sz000001":["51","name","000001"]},"m5":[],"prec":"12.07"}}}"#,
                TX_DATE,
            ),
            "sh601318" => a(403, "Forbidden", TX_DATE),
            "sh601111" => a(429, "", TX_DATE),
            "sh601222" => a(456, "", TX_DATE),
            "sh601333" => a(502, "Bad Gateway", TX_DATE),
            "sh601444" => a(200, "<html>502 Bad Gateway</html>", TX_DATE),
            "sh601777" => a(200, r#"{"code":-1,"msg":"param error","data":{}}"#, TX_DATE),
            "sh601555" => a(0, "slow", TX_DATE),
            _ => None,
        };
    }
    if let Some(secid) = path.split("secid=").nth(1).and_then(|s| s.split('&').next()) {
        return match secid {
            "1.600000" => a(456, "", DATE),
            _ => None,
        };
    }
    match path
        .split("symbol=")
        .nth(1)
        .map(|s| s.chars().take(8).collect::<String>())
        .as_deref()
    {
        Some("sh600000" | "sh600519" | "sh601888") => a(200, SINA_0936, DATE),
        _ => None,
    }
}

/// Requests the stub got: Tencent, Eastmoney, Sina.
type Counts = Arc<(AtomicU64, AtomicU64, AtomicU64)>;

/// Start the stub; returns its address and the requests it got.
async fn stub() -> (SocketAddr, Counts) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let count: Counts = Arc::new((AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0)));
    let n = count.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                return;
            };
            let n = n.clone();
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
                if path.contains("param=") {
                    n.0.fetch_add(1, Ordering::Relaxed);
                } else if path.contains("secid=") {
                    n.1.fetch_add(1, Ordering::Relaxed);
                } else {
                    n.2.fetch_add(1, Ordering::Relaxed);
                }
                let Some((status, body, date)) = answer(&path) else {
                    // Anything else: the connection is dropped without an answer.
                    return;
                };
                if status == 0 {
                    tokio::time::sleep(Duration::from_secs(3)).await;
                    return;
                }
                let resp = format!(
                    "HTTP/1.1 {status} X\r\nServer: TAPISIX/3.3.2\r\nDate: {date}\r\nContent-Type: text/html; charset=UTF-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            });
        }
    });
    (addr, count)
}

fn req(symbol: &str, exchange: Exchange) -> BarFetch {
    BarFetch {
        symbol: symbol.into(),
        exchange,
        period_s: 300,
        datalen: 3,
        timeout_ms: 500,
    }
}

/// Configuration with the chain Tencent, Eastmoney, Sina, all on the stub.
fn stub_config(dir: &std::path::Path, addr: SocketAddr) -> kunlun_quote::config::QuoteConfig {
    let mut cfg = config(dir);
    let src = &mut cfg.markets.cna.source;
    src.kind = SourceKind::Tencent;
    src.fallback = vec![SourceKind::Eastmoney, SourceKind::Sina];
    src.tencent.base_url = format!("http://{addr}/appstock/app/kline/mkline");
    src.eastmoney.base_url = format!("http://{addr}/api/qt/stock/kline/get");
    src.sina.base_url = format!("http://{addr}/kline");
    src.request_timeout_ms = 500;
    src.eastmoney.request_timeout_ms = Some(300);
    cfg
}

#[tokio::test]
async fn the_adapter_classifies_every_kind_of_answer() {
    let (addr, count) = stub().await;
    let source = SourceConfig {
        tencent: TencentEndpoint {
            base_url: format!("http://{addr}/appstock/app/kline/mkline"),
            ..TencentEndpoint::default()
        },
        request_timeout_ms: 500,
        ..SourceConfig::default()
    };
    let tx = TencentKline::new(&source, &BLOCK, tz()).unwrap();
    match tx.fetch(&req("600519", Exchange::Sse)).await {
        FetchOutcome::Bars {
            bars,
            http_status: 200,
            server_now_us,
            ..
        } => {
            assert_eq!(
                bars.iter().map(|b| (b.close.as_str(), b.volume)).collect::<Vec<_>>(),
                [("1454.79", 208_900), ("1454.70", 216_000), ("1453.90", 175_600)]
            );
            assert_eq!(server_now_us, Some(sh(2026, 11, 16, 15, 16, 28)));
        }
        other => panic!("{other:?}"),
    }
    match tx.fetch(&req("688981", Exchange::Sse)).await {
        FetchOutcome::Bars { bars, .. } => assert_eq!(bars[0].volume, 1_865_107, "STAR counts shares"),
        other => panic!("{other:?}"),
    }
    assert_eq!(
        tx.fetch(&req("699999", Exchange::Sse)).await,
        FetchOutcome::Unknown { http_status: 200 }
    );
    assert_eq!(
        tx.fetch(&req("000001", Exchange::Szse)).await,
        FetchOutcome::Empty { http_status: 200 },
        "a known code without bars"
    );
    let kind = |o: FetchOutcome| match o {
        FetchOutcome::Anomaly { kind, http_status, .. } => (kind, http_status),
        other => panic!("{other:?}"),
    };
    assert_eq!(
        kind(tx.fetch(&req("601318", Exchange::Sse)).await),
        (AnomalyKind::Blocked(403), 403)
    );
    assert_eq!(
        kind(tx.fetch(&req("601111", Exchange::Sse)).await),
        (AnomalyKind::Blocked(429), 429)
    );
    assert_eq!(
        kind(tx.fetch(&req("601222", Exchange::Sse)).await),
        (AnomalyKind::Blocked(456), 456)
    );
    assert_eq!(
        kind(tx.fetch(&req("601333", Exchange::Sse)).await),
        (AnomalyKind::Status(502), 502)
    );
    assert_eq!(
        kind(tx.fetch(&req("601444", Exchange::Sse)).await),
        (AnomalyKind::Body, 200)
    );
    assert_eq!(
        kind(tx.fetch(&req("601777", Exchange::Sse)).await),
        (AnomalyKind::Body, 200),
        "code other than 0"
    );
    assert_eq!(
        kind(tx.fetch(&req("601555", Exchange::Sse)).await),
        (AnomalyKind::Timeout, 0)
    );
    let (k, status) = kind(tx.fetch(&req("601666", Exchange::Sse)).await);
    assert_eq!(status, 0);
    assert!(
        matches!(k, AnomalyKind::Connect | AnomalyKind::Body),
        "a dropped connection: {k:?}"
    );
    assert_eq!(count.0.load(Ordering::Relaxed), 12);
}

/// The service with the chain built from its configuration: Tencent drops the connection,
/// Eastmoney blocks (its breaker opens at once), Sina answers in the same slot; the bars are
/// pushed under Sina's name and the fetch log names each source. While Eastmoney is paused, a
/// request Tencent fails goes straight to Sina.
#[tokio::test]
async fn a_request_goes_through_the_configured_chain() {
    let (addr, count) = stub().await;
    let dir = tempfile::tempdir().unwrap();
    let cfg = stub_config(dir.path(), addr);
    let clock = Clock::starting_at(sh(2026, 11, 2, 9, 37, 0));
    let unused = Arc::new(ScriptedBars::empty(clock.clone()));
    let svc = start_with_config_source(cfg.clone(), clock.clone(), unused).await;
    let mut raw = Raw::connect(svc.listener);
    raw.control("gateway", 5, ControlOp::Sync, vec![item("600000", None)])
        .await;
    let batch = raw.next_push().await;
    assert!(
        matches!(&batch.events[0], MarketEvent::Cna(u) if u.symbol == "600000" && u.source == "sina" && u.bars.len() == 4),
        "{batch:?}"
    );
    let seen = |c: &Counts| {
        (
            c.0.load(Ordering::Relaxed),
            c.1.load(Ordering::Relaxed),
            c.2.load(Ordering::Relaxed),
        )
    };
    assert_eq!(seen(&count), (1, 1, 1));
    let src = get_json(svc.admin, "/admin/source").await;
    let names: Vec<(String, String, u64)> = src["sources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| {
            (
                x["name"].as_str().unwrap().to_string(),
                x["breaker"]["state"].as_str().unwrap().to_string(),
                x["request_timeout_ms"].as_u64().unwrap(),
            )
        })
        .collect();
    let n = |a: &str, b: &str, t: u64| (a.to_string(), b.to_string(), t);
    assert_eq!(
        names,
        [
            n("tencent", "closed", 500),
            n("eastmoney", "open", 300),
            n("sina", "closed", 500)
        ]
    );
    assert!(
        src["sources"][0]["source"]
            .as_str()
            .unwrap()
            .starts_with("tencent:http://"),
        "{src}"
    );
    assert_eq!(src["sources"][0]["max_bars"], 800);
    // Another symbol during Eastmoney's pause: Tencent, then Sina.
    raw.control("gateway", 5, ControlOp::Add, vec![item("601888", None)])
        .await;
    let batch = raw.next_push().await;
    assert!(
        matches!(&batch.events[0], MarketEvent::Cna(u) if u.symbol == "601888" && u.source == "sina"),
        "{batch:?}"
    );
    assert_eq!(seen(&count), (2, 1, 2), "Eastmoney is skipped without a request");
    let (_, metrics) = get(svc.admin, "/metrics").await;
    for needle in [
        "kunlun_quote_fallback_total{market=\"cna\",reason=\"primary_failed\"} 2",
        "kunlun_quote_source_fetch_total{market=\"cna\",source=\"eastmoney\",outcome=\"blocked\"} 1",
        "kunlun_quote_source_fetch_total{market=\"cna\",source=\"sina\",outcome=\"ok\"} 2",
        "kunlun_quote_source_breaker_open{market=\"cna\",source=\"eastmoney\"} 1",
        "kunlun_quote_source_breaker_open{market=\"cna\",source=\"tencent\"} 0",
        "kunlun_quote_breaker_open{market=\"cna\"} 0",
    ] {
        assert!(metrics.contains(needle), "{needle}\n{metrics}");
    }
    svc.stop().await;
    let conn = cfg.database.connection();
    let pool = kunlun_db::pool::DbPool::open_existing(&kunlun_db::DbTarget::from_config(&conn).unwrap(), &conn)
        .await
        .unwrap();
    let mut c = pool.pool().acquire().await.unwrap();
    let log: Vec<(String, String, String)> = kunlun_quote::store::sql::fetch_log_oldest(&mut c, 100)
        .await
        .unwrap()
        .into_iter()
        .map(|(_, r)| (r.symbol, r.source, r.outcome))
        .collect();
    let row = |a: &str, b: &str, c: &str| (a.to_string(), b.to_string(), c.to_string());
    assert_eq!(
        log,
        vec![
            row("600000", "tencent", "anomaly"),
            row("600000", "eastmoney", "blocked"),
            row("600000", "sina", "ok"),
            row("601888", "tencent", "anomaly"),
            row("601888", "sina", "ok")
        ]
    );
    drop(c);
    pool.close().await;
}

/// `--probe-only` asks every source of the chain in rank order, each with its own timeout; it
/// succeeds only when each gave bars.
#[tokio::test]
async fn the_probe_asks_every_source_of_the_chain() {
    let (addr, count) = stub().await;
    let dir = tempfile::tempdir().unwrap();
    let cfg = stub_config(dir.path(), addr);
    let clock = Clock::starting_at(sh(2026, 11, 16, 15, 30, 0));
    let r = probe(&cfg, Some("600519"), &clock).await.unwrap();
    let heads: Vec<&String> = r.lines.iter().filter(|l| l.contains(" role=")).collect();
    assert_eq!(heads.len(), 3, "{:?}", r.lines);
    assert!(
        heads[0].starts_with("kunlun-quote probe: source=tencent symbol=600519 exchange=sse datalen=3")
            && heads[0].ends_with("role=primary rank=0"),
        "{heads:?}"
    );
    assert!(
        heads[1].starts_with("kunlun-quote probe: source=eastmoney") && heads[1].ends_with("role=fallback rank=1"),
        "{heads:?}"
    );
    assert!(
        heads[2].starts_with("kunlun-quote probe: source=sina") && heads[2].ends_with("role=fallback rank=2"),
        "{heads:?}"
    );
    assert!(r.lines.contains(&"kunlun-quote probe: bar end=2026-11-16 15:00:00 open=1453.00 high=1454.79 low=1452.07 close=1453.90 volume=175600 final=true".to_string()), "{:?}", r.lines);
    // Eastmoney drops 600519's connection: the probe fails though Tencent and Sina answer.
    assert!(!r.ok, "{:?}", r.lines);
    assert_eq!(
        r.lines.iter().filter(|l| l.contains("outcome=ok")).count(),
        2,
        "{:?}",
        r.lines
    );
    assert_eq!(
        (
            count.0.load(Ordering::Relaxed),
            count.1.load(Ordering::Relaxed),
            count.2.load(Ordering::Relaxed)
        ),
        (1, 1, 1)
    );
}
