//! The trading calendar's requests to the exchange sites.
//!
//! [`Fetcher`] has its own HTTP client: the `User-Agent` of `[calendar] user_agent` (a service
//! name, no personal data), `request_timeout_ms` for a whole request, gzip, no cookies, and none
//! of the K-line source's breaker or spacing. Two requests to one host start at least
//! `min_interval_ms` apart. Only public pages are read with `GET`.
//!
//! Every request becomes one `quote_calendar_fetch` row ([`fetch_row`]) and one count of
//! `kunlun_quote_calendar_fetch_total{kind,outcome}`; the caller gives the outcome once it has
//! used the body:
//!
//! | Outcome | Meaning |
//! |---|---|
//! | `ok` | Answered 200 and used |
//! | `unchanged` | Answered 200 with the same body as the previous answer of the URL, and used |
//! | `parse_failed` | Answered 200 with a body that could not be used |
//! | `http_error` | Another status, no answer (refused or reset connection), or a body over [`MAX_BODY_BYTES`] |
//! | `timeout` | No complete answer within `request_timeout_ms` |

use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

use kunlun_common::market::trading_calendar::content_sha256;
use tokio::sync::Mutex;
use tokio::time::Instant;

use crate::config::CalendarConfig;
use crate::core::clock::Clock;
use crate::store::rows::CalendarFetchRow;

/// Largest body read (bytes).
pub const MAX_BODY_BYTES: usize = 4 << 20;
/// Outcome `ok`.
pub const OUTCOME_OK: &str = "ok";
/// Outcome `unchanged`.
pub const OUTCOME_UNCHANGED: &str = "unchanged";
/// Outcome `parse_failed`.
pub const OUTCOME_PARSE_FAILED: &str = "parse_failed";
/// Outcome `http_error`.
pub const OUTCOME_HTTP_ERROR: &str = "http_error";
/// Outcome `timeout`.
pub const OUTCOME_TIMEOUT: &str = "timeout";

/// What a request asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FetchKind {
    /// A page of the SSE holiday list
    SseList,
    /// An SSE holiday notice
    SseNotice,
    /// A month of the SZSE calendar
    SzseMonth,
}

impl FetchKind {
    /// Stored literal: `sse_list`, `sse_notice`, `szse_month`.
    pub const fn as_str(self) -> &'static str {
        match self {
            FetchKind::SseList => "sse_list",
            FetchKind::SseNotice => "sse_notice",
            FetchKind::SzseMonth => "szse_month",
        }
    }
}

/// Why a request gave no usable answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// No complete answer in time
    Timeout(String),
    /// No answer: the connection failed
    Transport(String),
    /// An HTTP status other than 200
    Status(u16),
    /// The body is larger than [`MAX_BODY_BYTES`]
    TooLarge,
}

impl Failure {
    /// The fetch row's outcome.
    pub const fn outcome(&self) -> &'static str {
        match self {
            Failure::Timeout(_) => OUTCOME_TIMEOUT,
            Failure::Transport(_) | Failure::Status(_) | Failure::TooLarge => OUTCOME_HTTP_ERROR,
        }
    }

    /// Description.
    pub fn detail(&self) -> String {
        match self {
            Failure::Timeout(e) => format!("timeout: {e}"),
            Failure::Transport(e) => format!("no answer: {e}"),
            Failure::Status(s) => format!("HTTP {s}"),
            Failure::TooLarge => format!("body over {MAX_BODY_BYTES} bytes"),
        }
    }
}

/// The answer to one request.
#[derive(Debug, Clone)]
pub struct Answer {
    /// The URL asked
    pub url: String,
    /// When the request started (UTC unix microseconds; unique among the fetcher's requests)
    pub started_us: i64,
    /// HTTP status; 0 without an answer
    pub http_status: u16,
    /// Size of the body read
    pub bytes: u64,
    /// `sha256:<hex>` of the body; empty without one
    pub content_sha256: String,
    /// The body (UTF-8, invalid sequences replaced), or why there is none to use
    pub body: Result<String, Failure>,
}

impl Answer {
    /// The body, empty without one.
    pub fn text(&self) -> &str {
        self.body.as_deref().unwrap_or("")
    }
}

/// The row of `answer` with `outcome` and `detail`.
pub fn fetch_row(kind: FetchKind, answer: &Answer, outcome: &str, detail: &str) -> CalendarFetchRow {
    CalendarFetchRow {
        fetched_us: answer.started_us,
        kind: kind.as_str().into(),
        url: answer.url.clone(),
        http_status: answer.http_status,
        bytes: answer.bytes,
        content_sha256: answer.content_sha256.clone(),
        outcome: outcome.into(),
        detail: detail.into(),
    }
}

/// The calendar's HTTP client (see the module documentation).
pub struct Fetcher {
    client: reqwest::Client,
    min_interval: Duration,
    clock: Clock,
    last_us: AtomicI64,
    /// Start of the last request to each host.
    hosts: Mutex<HashMap<String, Instant>>,
}

impl std::fmt::Debug for Fetcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Fetcher")
            .field("min_interval", &self.min_interval)
            .finish_non_exhaustive()
    }
}

impl Fetcher {
    /// A client with the settings of `[calendar]`; makes no request.
    pub fn new(cfg: &CalendarConfig, clock: Clock) -> Result<Self, String> {
        let timeout = Duration::from_millis(cfg.request_timeout_ms.max(1));
        let client = reqwest::Client::builder()
            .user_agent(cfg.user_agent.clone())
            .timeout(timeout)
            .connect_timeout(timeout)
            .gzip(true)
            .build()
            .map_err(|e| format!("[calendar] cannot build the HTTP client: {e}"))?;
        Ok(Self {
            client,
            min_interval: Duration::from_millis(cfg.min_interval_ms),
            clock,
            last_us: AtomicI64::new(0),
            hosts: Mutex::new(HashMap::new()),
        })
    }

    /// Wait until the host of `url` may be asked again and take its turn.
    async fn take_turn(&self, url: &str) {
        let host = reqwest::Url::parse(url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_string))
            .unwrap_or_default();
        let mut hosts = self.hosts.lock().await;
        if let Some(prev) = hosts.get(&host) {
            tokio::time::sleep_until(*prev + self.min_interval).await;
        }
        hosts.insert(host, Instant::now());
    }

    /// A start time later than every earlier request's.
    fn start_us(&self) -> i64 {
        let now = self.clock.now_us();
        let mut prev = self.last_us.load(Ordering::Relaxed);
        loop {
            let next = now.max(prev.saturating_add(1));
            match self
                .last_us
                .compare_exchange(prev, next, Ordering::Relaxed, Ordering::Relaxed)
            {
                Ok(_) => {
                    return next;
                }
                Err(p) => {
                    prev = p;
                }
            }
        }
    }

    /// `GET url`.
    pub async fn get(&self, url: &str) -> Answer {
        self.take_turn(url).await;
        let started_us = self.start_us();
        let mut answer = Answer {
            url: url.to_string(),
            started_us,
            http_status: 0,
            bytes: 0,
            content_sha256: String::new(),
            body: Err(Failure::Status(0)),
        };
        let failure = |e: &reqwest::Error| {
            if e.is_timeout() {
                Failure::Timeout(e.to_string())
            } else {
                Failure::Transport(e.to_string())
            }
        };
        let mut resp = match self.client.get(url).send().await {
            Ok(r) => r,
            Err(e) => {
                answer.body = Err(failure(&e));
                return answer;
            }
        };
        answer.http_status = resp.status().as_u16();
        let mut buf: Vec<u8> = Vec::new();
        loop {
            match resp.chunk().await {
                Ok(Some(chunk)) => {
                    if buf.len() + chunk.len() > MAX_BODY_BYTES {
                        answer.bytes = (buf.len() + chunk.len()) as u64;
                        answer.body = Err(Failure::TooLarge);
                        return answer;
                    }
                    buf.extend_from_slice(&chunk);
                }
                Ok(None) => {
                    break;
                }
                Err(e) => {
                    answer.bytes = buf.len() as u64;
                    answer.body = Err(failure(&e));
                    return answer;
                }
            }
        }
        answer.bytes = buf.len() as u64;
        if !buf.is_empty() {
            answer.content_sha256 = content_sha256(&buf);
        }
        answer.body = if answer.http_status == 200 {
            Ok(String::from_utf8_lossy(&buf).into_owned())
        } else {
            Err(Failure::Status(answer.http_status))
        };
        answer
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// A server answering every request with `status` and `body` (`status` 0: no answer).
    async fn server(status: u16, body: &'static str) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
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
                    if status == 0 {
                        return;
                    }
                    let head = format!(
                        "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = sock.write_all(head.as_bytes()).await;
                    let _ = sock.write_all(body.as_bytes()).await;
                });
            }
        });
        format!("http://{addr}/page")
    }

    fn fetcher(min_interval_ms: u64) -> Fetcher {
        let cfg = CalendarConfig {
            min_interval_ms,
            request_timeout_ms: 2_000,
            ..CalendarConfig::default()
        };
        Fetcher::new(&cfg, Clock::from_fn(|| 1_000)).unwrap()
    }

    #[tokio::test]
    async fn answers_and_failures() {
        let f = fetcher(0);
        let ok = f.get(&server(200, "休市").await).await;
        assert_eq!((ok.http_status, ok.bytes, ok.text()), (200, 6, "休市"));
        assert_eq!(ok.content_sha256, content_sha256("休市".as_bytes()));
        assert_eq!(ok.started_us, 1_000);
        let missing = f.get(&server(404, "gone").await).await;
        assert_eq!(
            (missing.http_status, missing.body.clone().unwrap_err(), missing.bytes),
            (404, Failure::Status(404), 4)
        );
        assert_eq!(missing.started_us, 1_001, "start times stay unique under a still clock");
        let dropped = f.get(&server(0, "").await).await;
        assert_eq!(dropped.http_status, 0);
        assert!(matches!(dropped.body, Err(Failure::Transport(_))), "{dropped:?}");
        assert_eq!(dropped.body.as_ref().unwrap_err().outcome(), OUTCOME_HTTP_ERROR);
        let row = fetch_row(FetchKind::SseList, &ok, OUTCOME_OK, "");
        assert_eq!(
            (
                row.kind.as_str(),
                row.http_status,
                row.bytes,
                row.outcome.as_str(),
                row.fetched_us
            ),
            ("sse_list", 200, 6, "ok", 1_000)
        );
        assert_eq!(Failure::Timeout("x".into()).outcome(), OUTCOME_TIMEOUT);
        assert_eq!(Failure::Status(503).detail(), "HTTP 503");
    }

    #[tokio::test]
    async fn requests_to_one_host_are_spaced() {
        let f = fetcher(300);
        let url = server(200, "x").await;
        let began = std::time::Instant::now();
        for _ in 0..3 {
            assert_eq!(f.get(&url).await.http_status, 200);
        }
        assert!(began.elapsed() >= Duration::from_millis(600), "{:?}", began.elapsed());
    }
}
