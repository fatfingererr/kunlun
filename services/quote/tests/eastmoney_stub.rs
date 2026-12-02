//! The Eastmoney adapter against a local stub HTTP server that answers like the endpoint (and
//! like it does when it fails), then the service with Eastmoney as its primary source and Sina as
//! the fallback, both on the stub: a blocked Eastmoney hands the request to Sina, whose bars are
//! pushed under its name, and the probe asks both sources.

mod common;

use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use common::*;
use kunlun_common::market::Exchange;
use kunlun_common::quote::sub::{ControlOp, MarketEvent, Notice};
use kunlun_quote::config::{EastmoneyEndpoint, SourceConfig, SourceKind};
use kunlun_quote::core::clock::Clock;
use kunlun_quote::markets::cna::source::eastmoney::EastmoneyKline;
use kunlun_quote::markets::cna::source::scripted::ScriptedBars;
use kunlun_quote::markets::cna::source::{AnomalyKind, BarFetch, CnaBarSource, FetchOutcome};
use kunlun_quote::probe::probe;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const EM_1352: &str = include_str!("fixtures/eastmoney/sh600519_1352.json");
const EM_UNKNOWN: &str = include_str!("fixtures/eastmoney/unknown_699999.json");
const SINA_0936: &str = include_str!("fixtures/sina/sh600000_0936.json");
const BLOCK: [u16; 3] = [403, 429, 456];

/// What the stub answers: Eastmoney by `secid`, Sina by `symbol`.
fn answer(path: &str) -> Option<(u16, String)> {
    let a = |s: u16, b: &str| Some((s, b.to_string()));
    if let Some(secid) = path.split("secid=").nth(1).and_then(|s| s.split('&').next()) {
        return match secid {
            "1.600519" | "1.600002" => a(200, EM_1352),
            "1.600001" => a(200, EM_UNKNOWN),
            "0.000001" => a(200, r#"{"rc":0,"data":{"code":"000001","market":0,"klines":[]}}"#),
            "1.601318" => a(403, "Forbidden"),
            "1.601111" => a(429, ""),
            "1.600000" | "1.601222" => a(456, ""),
            "1.601333" => a(503, "Service Unavailable"),
            "1.601444" => a(200, "<html>The resource cannot be found.</html>"),
            "1.601555" => a(0, "slow"),
            _ => None,
        };
    }
    match path
        .split("symbol=")
        .nth(1)
        .map(|s| s.chars().take(8).collect::<String>())
        .as_deref()
    {
        Some("sh600000" | "sh600519") => a(200, SINA_0936),
        _ => None,
    }
}

/// Start the stub; returns its address and the requests it got (Eastmoney, Sina).
async fn stub() -> (SocketAddr, Arc<(AtomicU64, AtomicU64)>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let count = Arc::new((AtomicU64::new(0), AtomicU64::new(0)));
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
                if path.contains("secid=") {
                    n.0.fetch_add(1, Ordering::Relaxed);
                } else {
                    n.1.fetch_add(1, Ordering::Relaxed);
                }
                let Some((status, body)) = answer(&path) else {
                    // Anything else: the connection is dropped without an answer.
                    return;
                };
                if status == 0 {
                    tokio::time::sleep(Duration::from_secs(3)).await;
                    return;
                }
                let resp = format!(
                    "HTTP/1.1 {status} X\r\nServer: Microsoft-IIS/10.0\r\nDate: Tue, 03 Nov 2026 05:52:27 GMT\r\nContent-Type: application/json; charset=UTF-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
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

/// Configuration with both HTTPS sources on the stub.
fn stub_config(dir: &std::path::Path, addr: SocketAddr) -> kunlun_quote::config::QuoteConfig {
    let mut cfg = config(dir);
    let src = &mut cfg.markets.cna.source;
    src.kind = SourceKind::Eastmoney;
    src.fallback = vec![SourceKind::Sina];
    src.eastmoney.base_url = format!("http://{addr}/api/qt/stock/kline/get");
    src.sina.base_url = format!("http://{addr}/kline");
    src.request_timeout_ms = 500;
    cfg
}

#[tokio::test]
async fn the_adapter_classifies_every_kind_of_answer() {
    let (addr, count) = stub().await;
    let source = SourceConfig {
        eastmoney: EastmoneyEndpoint {
            base_url: format!("http://{addr}/api/qt/stock/kline/get"),
            ..EastmoneyEndpoint::default()
        },
        request_timeout_ms: 500,
        ..SourceConfig::default()
    };
    let em = EastmoneyKline::new(&source, &BLOCK, tz()).unwrap();
    match em.fetch(&req("600519", Exchange::Sse)).await {
        FetchOutcome::Bars {
            bars,
            http_status: 200,
            server_now_us,
            ..
        } => {
            assert_eq!(bars.len(), 3);
            assert_eq!(bars[2].volume, 28_100, "lots of 100 shares");
            assert_eq!(server_now_us, Some(sh(2026, 11, 3, 13, 52, 27)));
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(
        em.fetch(&req("600001", Exchange::Sse)).await,
        FetchOutcome::Unknown { http_status: 200 }
    );
    assert_eq!(
        em.fetch(&req("000001", Exchange::Szse)).await,
        FetchOutcome::Unknown { http_status: 200 },
        "no klines"
    );
    let kind = |o: FetchOutcome| match o {
        FetchOutcome::Anomaly { kind, http_status, .. } => (kind, http_status),
        other => panic!("{other:?}"),
    };
    assert_eq!(
        kind(em.fetch(&req("601318", Exchange::Sse)).await),
        (AnomalyKind::Blocked(403), 403)
    );
    assert_eq!(
        kind(em.fetch(&req("601111", Exchange::Sse)).await),
        (AnomalyKind::Blocked(429), 429)
    );
    assert_eq!(
        kind(em.fetch(&req("601222", Exchange::Sse)).await),
        (AnomalyKind::Blocked(456), 456)
    );
    assert_eq!(
        kind(em.fetch(&req("601333", Exchange::Sse)).await),
        (AnomalyKind::Status(503), 503)
    );
    assert_eq!(
        kind(em.fetch(&req("601444", Exchange::Sse)).await),
        (AnomalyKind::Body, 200)
    );
    assert_eq!(
        kind(em.fetch(&req("601555", Exchange::Sse)).await),
        (AnomalyKind::Timeout, 0)
    );
    let (k, status) = kind(em.fetch(&req("601666", Exchange::Sse)).await);
    assert_eq!(status, 0);
    assert!(
        matches!(k, AnomalyKind::Connect | AnomalyKind::Body),
        "a dropped connection: {k:?}"
    );
    // An answer for another code than the one asked for.
    assert_eq!(
        kind(em.fetch(&req("600002", Exchange::Sse)).await),
        (AnomalyKind::Body, 200)
    );
    assert_eq!(count.0.load(Ordering::Relaxed), 11);
}

/// The service with Eastmoney first and Sina as the fallback: Eastmoney blocks, the same request
/// goes to Sina, its bars are pushed under its name and nothing is announced (the fallback
/// serves). While Eastmoney's breaker is open, a new symbol goes to Sina directly.
#[tokio::test]
async fn a_blocked_primary_hands_the_request_to_the_fallback() {
    let (addr, count) = stub().await;
    let dir = tempfile::tempdir().unwrap();
    let cfg = stub_config(dir.path(), addr);
    let clock = Clock::starting_at(sh(2026, 11, 2, 9, 37, 0));
    let unused = Arc::new(ScriptedBars::empty(clock.clone()));
    let svc = start_with_config_source(cfg.clone(), clock.clone(), unused).await;
    let mut raw = Raw::connect(svc.listener);
    let ack = raw
        .control("gateway", 5, ControlOp::Sync, vec![item("600000", None)])
        .await;
    assert_eq!(ack.active, vec![sym("600000")]);
    let batch = raw.next_push().await;
    match &batch.events[0] {
        MarketEvent::Cna(u) => {
            assert_eq!(
                (u.symbol.as_str(), u.source.as_str(), u.bars.len()),
                ("600000", "sina", 4)
            );
        }
        other => panic!("{other:?}"),
    }
    assert!(
        !batch.events.iter().any(|e| matches!(
            e,
            MarketEvent::Notice {
                notice: Notice::SourceDegraded { .. }
            }
        )),
        "the fallback serves: {batch:?}"
    );
    assert_eq!(
        (count.0.load(Ordering::Relaxed), count.1.load(Ordering::Relaxed)),
        (1, 1)
    );
    let src = get_json(svc.admin, "/admin/source").await;
    let (em, sina) = (&src["sources"][0], &src["sources"][1]);
    assert_eq!(
        (em["name"].clone(), em["breaker"]["state"].clone()),
        (serde_json::json!("eastmoney"), serde_json::json!("open"))
    );
    assert_eq!(
        (src["active"].clone(), src["on_fallback"].clone()),
        (serde_json::json!("sina"), serde_json::json!(true))
    );
    assert_eq!(
        (sina["name"].clone(), sina["breaker"]["state"].clone()),
        (serde_json::json!("sina"), serde_json::json!("closed"))
    );
    assert_eq!(
        (em["max_bars"].clone(), sina["max_bars"].clone()),
        (serde_json::json!(1536), serde_json::json!(5025))
    );
    assert!(em["source"].as_str().unwrap().starts_with("eastmoney:http://"), "{src}");
    // During the pause a new symbol goes to Sina at once.
    raw.control("gateway", 5, ControlOp::Add, vec![item("600519", None)])
        .await;
    let batch = raw.next_push().await;
    assert!(
        matches!(&batch.events[0], MarketEvent::Cna(u) if u.symbol == "600519" && u.source == "sina"),
        "{batch:?}"
    );
    assert_eq!(
        (count.0.load(Ordering::Relaxed), count.1.load(Ordering::Relaxed)),
        (1, 2),
        "Eastmoney is not asked during its pause"
    );
    let sched = get_json(svc.admin, "/admin/schedule").await;
    assert!(
        sched["symbols"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s["last_source"] == "sina"),
        "{sched}"
    );
    let (_, metrics) = get(svc.admin, "/metrics").await;
    for needle in [
        "kunlun_quote_fallback_total{market=\"cna\",reason=\"primary_failed\"} 1",
        "kunlun_quote_fallback_total{market=\"cna\",reason=\"primary_paused\"} 1",
        "kunlun_quote_source_switch_total{market=\"cna\",to=\"sina\"} 1",
        "kunlun_quote_source_fetch_total{market=\"cna\",source=\"eastmoney\",outcome=\"blocked\"} 1",
        "kunlun_quote_source_fetch_total{market=\"cna\",source=\"sina\",outcome=\"ok\"} 2",
        "kunlun_quote_breaker_open{market=\"cna\"} 1",
        "kunlun_quote_fallback_active{market=\"cna\"} 1",
        "kunlun_quote_source_breaker_open{market=\"cna\",source=\"eastmoney\"} 1",
        "kunlun_quote_source_breaker_open{market=\"cna\",source=\"sina\"} 0",
        "kunlun_quote_http_status_total{code=\"456\"} 1",
    ] {
        assert!(metrics.contains(needle), "{needle}\n{metrics}");
    }
    svc.stop().await;
    // The store names the source of every bar and of every request.
    let conn = cfg.database.connection();
    let pool = kunlun_db::pool::DbPool::open_existing(&kunlun_db::DbTarget::from_config(&conn).unwrap(), &conn)
        .await
        .unwrap();
    let mut c = pool.pool().acquire().await.unwrap();
    let bars = kunlun_quote::store::sql::bars_page(&mut c, None, 1_000).await.unwrap();
    assert_eq!(bars.len(), 8);
    assert!(bars.iter().all(|r| r.source == "sina"), "{bars:?}");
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
            row("600000", "eastmoney", "blocked"),
            row("600000", "sina", "ok"),
            row("600519", "sina", "ok")
        ]
    );
    drop(c);
    pool.close().await;
}

/// `--probe-only` asks the primary and the fallback; it succeeds only when both gave bars.
#[tokio::test]
async fn the_probe_asks_both_sources() {
    let (addr, count) = stub().await;
    let dir = tempfile::tempdir().unwrap();
    let cfg = stub_config(dir.path(), addr);
    let clock = Clock::starting_at(sh(2026, 11, 3, 13, 53, 0));
    let r = probe(&cfg, Some("600519"), &clock).await.unwrap();
    assert!(r.ok, "{:?}", r.lines);
    let heads: Vec<&String> = r.lines.iter().filter(|l| l.contains(" role=")).collect();
    assert_eq!(heads.len(), 2, "{:?}", r.lines);
    assert!(
        heads[0].starts_with("kunlun-quote probe: source=eastmoney symbol=600519 exchange=sse datalen=3")
            && heads[0].ends_with("role=primary rank=0"),
        "{heads:?}"
    );
    assert!(
        heads[1].starts_with("kunlun-quote probe: source=sina symbol=600519")
            && heads[1].ends_with("role=fallback rank=1"),
        "{heads:?}"
    );
    assert!(r.lines.contains(&"kunlun-quote probe: bar end=2026-11-03 13:55:00 open=1467.00 high=1469.00 low=1466.68 close=1468.70 volume=28100 final=false".to_string()), "{:?}", r.lines);
    assert_eq!(
        (count.0.load(Ordering::Relaxed), count.1.load(Ordering::Relaxed)),
        (1, 1)
    );
    // A blocked primary fails the probe even though the fallback answers.
    let r = probe(&cfg, Some("600000"), &clock).await.unwrap();
    assert!(!r.ok, "{:?}", r.lines);
    assert!(
        r.lines
            .iter()
            .any(|l| l.contains("outcome=blocked kind=blocked http=456")),
        "{:?}",
        r.lines
    );
    assert!(
        r.lines.iter().filter(|l| l.contains("outcome=ok")).count() == 1,
        "{:?}",
        r.lines
    );
}
