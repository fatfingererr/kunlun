//! The K-line adapter against a local stub HTTP server that answers like the endpoint, and like
//! it does when it fails: unknown symbol, no bars, blocking statuses, a server error, a page
//! instead of JSON, no answer in time, a dropped connection. Then the service with that
//! source: a blocking status opens the breaker and every session is told.

mod common;

use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use common::*;
use kunlun_common::market::Exchange;
use kunlun_common::quote::sub::{ControlOp, MarketEvent, Notice};
use kunlun_quote::config::{SinaEndpoint, SourceConfig, SourceKind};
use kunlun_quote::core::clock::Clock;
use kunlun_quote::markets::cna::source::scripted::ScriptedBars;
use kunlun_quote::markets::cna::source::sina::SinaKline;
use kunlun_quote::markets::cna::source::{AnomalyKind, BarFetch, CnaBarSource, FetchOutcome};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const AT_0936: &str = include_str!("fixtures/sina/sh600000_0936.json");
const BLOCK: [u16; 3] = [403, 429, 456];

/// What the stub answers for a code.
fn answer(code: &str) -> Option<(u16, String)> {
    let a = |s: u16, b: &str| Some((s, b.to_string()));
    match code {
        "sh600000" => a(200, AT_0936),
        "sh600001" => a(200, "null"),
        "sz000001" => a(200, "[]"),
        "sh601318" => a(403, "Forbidden"),
        "sh601111" => a(429, "Too Many Requests"),
        "sh601222" => a(456, ""),
        "sh601333" => a(503, "Service Unavailable"),
        "sh601444" => a(200, "<html>moved</html>"),
        "sh601555" => a(0, "slow"),
        _ => None,
    }
}

/// Start the stub; returns its address and the number of requests it got.
async fn stub() -> (SocketAddr, Arc<AtomicU64>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let count = Arc::new(AtomicU64::new(0));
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
                n.fetch_add(1, Ordering::Relaxed);
                let head = String::from_utf8_lossy(&buf[..got]).to_string();
                let code = head
                    .split("symbol=")
                    .nth(1)
                    .map(|s| s.chars().take(8).collect::<String>())
                    .unwrap_or_default();
                let Some((status, body)) = answer(&code) else {
                    // An unknown code: the connection is dropped without an answer.
                    return;
                };
                if status == 0 {
                    tokio::time::sleep(Duration::from_secs(3)).await;
                    return;
                }
                let resp = format!(
                    "HTTP/1.1 {status} X\r\nDate: Mon, 02 Nov 2026 01:36:40 GMT\r\nContent-Type: application/json; charset=gbk\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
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
        datalen: 4,
        timeout_ms: 500,
    }
}

#[tokio::test]
async fn the_adapter_classifies_every_kind_of_answer() {
    let (addr, count) = stub().await;
    let source = SourceConfig {
        sina: SinaEndpoint {
            base_url: format!("http://{addr}/kline"),
            ..SinaEndpoint::default()
        },
        request_timeout_ms: 500,
        ..SourceConfig::default()
    };
    let sina = SinaKline::new(&source, &BLOCK, tz()).unwrap();
    match sina.fetch(&req("600000", Exchange::Sse)).await {
        FetchOutcome::Bars {
            bars,
            http_status: 200,
            server_now_us,
            ..
        } => {
            assert_eq!(bars.len(), 4);
            assert_eq!(server_now_us, Some(sh(2026, 11, 2, 9, 36, 40)));
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(
        sina.fetch(&req("600001", Exchange::Sse)).await,
        FetchOutcome::Unknown { http_status: 200 }
    );
    assert_eq!(
        sina.fetch(&req("000001", Exchange::Szse)).await,
        FetchOutcome::Empty { http_status: 200 }
    );
    let kind = |o: FetchOutcome| match o {
        FetchOutcome::Anomaly { kind, http_status, .. } => (kind, http_status),
        other => panic!("{other:?}"),
    };
    assert_eq!(
        kind(sina.fetch(&req("601318", Exchange::Sse)).await),
        (AnomalyKind::Blocked(403), 403)
    );
    assert_eq!(
        kind(sina.fetch(&req("601111", Exchange::Sse)).await),
        (AnomalyKind::Blocked(429), 429)
    );
    assert_eq!(
        kind(sina.fetch(&req("601222", Exchange::Sse)).await),
        (AnomalyKind::Blocked(456), 456)
    );
    assert_eq!(
        kind(sina.fetch(&req("601333", Exchange::Sse)).await),
        (AnomalyKind::Status(503), 503)
    );
    assert_eq!(
        kind(sina.fetch(&req("601444", Exchange::Sse)).await),
        (AnomalyKind::Body, 200)
    );
    assert_eq!(
        kind(sina.fetch(&req("601555", Exchange::Sse)).await),
        (AnomalyKind::Timeout, 0)
    );
    let (k, status) = kind(sina.fetch(&req("601666", Exchange::Sse)).await);
    assert_eq!(status, 0);
    assert!(
        matches!(k, AnomalyKind::Connect | AnomalyKind::Body),
        "a dropped connection: {k:?}"
    );
    assert_eq!(count.load(Ordering::Relaxed), 10);
}

/// The service with the K-line source: a blocking status opens the breaker at once; the
/// sessions are told and no request goes out during the pause.
#[tokio::test]
async fn a_blocking_status_pauses_the_source() {
    let (addr, count) = stub().await;
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = config(dir.path());
    cfg.markets.cna.source.kind = SourceKind::Sina;
    cfg.markets.cna.source.sina.base_url = format!("http://{addr}/kline");
    cfg.markets.cna.source.request_timeout_ms = 500;
    let clock = Clock::starting_at(sh(2026, 11, 2, 10, 1, 0));
    // The scripted source is not used: the service builds the K-line source from its config.
    let unused = Arc::new(ScriptedBars::empty(clock.clone()));
    let svc = start_with_config_source(cfg, clock.clone(), unused).await;
    let mut raw = Raw::connect(svc.listener);
    let ack = raw
        .control("gateway", 5, ControlOp::Sync, vec![item("601222", None)])
        .await;
    assert_eq!(ack.active, vec![sym("601222")]);
    let batch = raw.next_push().await;
    match &batch.events[0] {
        MarketEvent::Notice {
            notice: Notice::SourceDegraded { reason, until_us, .. },
        } => {
            assert!(reason.contains("456"), "{reason}");
            assert!(*until_us >= clock.now_us() + 25_000_000, "a 30 s pause");
        }
        other => panic!("{other:?}"),
    }
    let src = get_json(svc.admin, "/admin/source").await;
    assert_eq!(src["sources"][0]["breaker"]["state"], "open");
    assert_eq!(
        (src["sources"][0]["name"].clone(), src["active"].clone()),
        (serde_json::json!("sina"), serde_json::Value::Null)
    );
    let snap = raw.query(&[sym("601222")]).await;
    assert!(snap.quotes.is_empty(), "no data yet");
    // Another subscription during the pause: no request goes out.
    raw.control("gateway", 5, ControlOp::Add, vec![item("600000", None)])
        .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(count.load(Ordering::Relaxed), 1);
    let (_, metrics) = get(svc.admin, "/metrics").await;
    assert!(
        metrics.contains("kunlun_quote_breaker_open{market=\"cna\"} 1"),
        "{metrics}"
    );
    assert!(
        metrics.contains("kunlun_quote_http_status_total{code=\"456\"} 1"),
        "{metrics}"
    );
    svc.stop().await;
}
