//! [`QuoteServiceClient`]: K18 requests to the quote service.
//!
//! One `RedundantChannel` labelled `position_quote` to `[quote] addr` (cumulative
//! acknowledgments, one slot unless configured, reconnecting on its own). Every fetch is one
//! `send_request` of `[0x14][QuoteRequest JSON]`; the quote service answers with
//! `commit_with_reply` and the `QuoteResponse` JSON as the reply bytes (see
//! [`kunlun_common::quote`]). A response must echo the request's `request_id`. While the service
//! is unreachable a fetch fails at once (no slot is up); a reply status other than OK is a
//! refusal with the service's reason.
//!
//! With `[calendar] source = "quote"` the client also keeps the trading calendar of the target
//! day: the first request carries `calendar: true`, and so does the first one sent once
//! [`CALENDAR_REFRESH_US`] of engine time have passed since the last answered request that
//! carried it. The calendar of the answer replaces the one in use ([`PositionCalendar::apply`]);
//! an answer without one (kunlun-quote does not serve it, or has none yet) is logged once as
//! `position.calendar: unsupported`. A request that fails or goes unanswered passes the turn to the
//! next one. While the poll list is empty nothing is fetched, so a task of its own asks for the
//! calendar alone (no symbols) every `[quote] poll_interval_ms` once it is due.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use kunlun_common::market::trading_calendar::CalendarSnapshot;
use kunlun_common::quote::{QuoteRequest, QuoteResponse, QuoteSymbol};
use kunlun_common::redundant_channel::{run_reconnect_loop, RedundantChannel};
use kunlun_common::transport_tcp::TcpTransport;
use kunlun_common::uds_mux_protocol::{ChannelId, SHARD_ID_NONE};
use tokio::task::JoinHandle;
use tracing::{debug, info};

use super::{QuoteError, QuoteSource, CLIENT};
use crate::config::PositionConfig;
use crate::engine::actor::{micros, Clock};
use crate::targets::PositionCalendar;

/// Extra time the channel waits for a reply beyond the request timeout, so the poller's own
/// timeout decides first.
const REPLY_GRACE: Duration = Duration::from_millis(100);

/// Engine time (microseconds) after the last answered request that asked for the trading
/// calendar before a request asks for it again.
pub const CALENDAR_REFRESH_US: i64 = 60_000_000;

/// Client of the quote service.
pub struct QuoteServiceClient {
    inner: Arc<Inner>,
}

struct Inner {
    channel: Arc<RedundantChannel<TcpTransport>>,
    next_id: AtomicU64,
    timeout: Duration,
    /// The trading calendar kept with the queries (`[calendar] source = "quote"`).
    calendar: Option<CalendarAsk>,
}

/// The trading calendar asked for with the queries.
struct CalendarAsk {
    calendar: Arc<PositionCalendar>,
    clock: Clock,
    /// Engine time of the last request that asked for the calendar, unless it failed.
    last_us: Mutex<Option<i64>>,
}

impl CalendarAsk {
    fn last(&self) -> MutexGuard<'_, Option<i64>> {
        self.last_us.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The turn to ask for the calendar, when it is due.
    fn claim(&self) -> Option<Claim<'_>> {
        let now = micros((self.clock)());
        let mut last = self.last();
        if last.is_some_and(|t| now.saturating_sub(t) < CALENDAR_REFRESH_US) {
            return None;
        }
        let previous = last.replace(now);
        Some(Claim {
            ask: self,
            at: now,
            previous,
            answered: false,
        })
    }
}

/// A request that asks for the calendar. Dropped before it is answered (failed, timed out), it
/// gives the turn back so the next request asks again.
struct Claim<'a> {
    ask: &'a CalendarAsk,
    at: i64,
    previous: Option<i64>,
    answered: bool,
}

impl Claim<'_> {
    /// The answer came, with `calendar` or without one.
    fn answered(mut self, calendar: Option<&CalendarSnapshot>) {
        self.answered = true;
        match calendar {
            Some(s) => {
                self.ask.calendar.apply(s);
            }
            None => self.ask.calendar.no_calendar_answered(),
        }
    }
}

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        if !self.answered {
            let mut last = self.ask.last();
            if *last == Some(self.at) {
                *last = self.previous;
            }
        }
    }
}

impl Inner {
    /// One request: `symbols`, and the calendar when `calendar`.
    async fn request(&self, symbols: &[QuoteSymbol], calendar: bool) -> Result<QuoteResponse, QuoteError> {
        let request_id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let req = QuoteRequest {
            request_id,
            client: CLIENT.to_string(),
            symbols: symbols.to_vec(),
            calendar,
        };
        let payload = req
            .encode()
            .map_err(|e| QuoteError::Invalid(format!("cannot encode the request: {e}")))?;
        let reply = self
            .channel
            .send_request(Bytes::from(payload), self.timeout)
            .await
            .map_err(|e| QuoteError::Unavailable(e.to_string()))?;
        let resp = QuoteResponse::decode(&reply).map_err(|e| QuoteError::Invalid(e.to_string()))?;
        if resp.request_id != request_id {
            return Err(QuoteError::Invalid(format!(
                "the answer to request {request_id} carries request_id {}",
                resp.request_id
            )));
        }
        Ok(resp)
    }

    /// One request for `symbols`, asking for the calendar when it is due.
    async fn fetch(&self, symbols: &[QuoteSymbol]) -> Result<QuoteResponse, QuoteError> {
        let claim = self.calendar.as_ref().and_then(CalendarAsk::claim);
        let resp = self.request(symbols, claim.is_some()).await?;
        if let Some(c) = claim {
            c.answered(resp.calendar.as_ref());
        }
        Ok(resp)
    }
}

/// Ask for the calendar alone every `every` once it is due (no query of the poll list asked for
/// it meanwhile).
async fn ask_calendar(inner: Arc<Inner>, every: Duration) {
    let mut tick = tokio::time::interval(every);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        let Some(claim) = inner.calendar.as_ref().and_then(CalendarAsk::claim) else {
            continue;
        };
        match inner.request(&[], true).await {
            Ok(resp) => claim.answered(resp.calendar.as_ref()),
            Err(e) => debug!("position.calendar: ask.failed err=\"{e}\" hint=\"asked again at the next request\""),
        }
    }
}

impl QuoteServiceClient {
    /// Open the `position_quote` channel to `[quote] addr`; with `calendar` the queries keep it
    /// (`clock` tells when the calendar is due). The returned tasks are the channel's reconnect
    /// loops and, with `calendar`, the task that asks for it while nothing is fetched. Must run
    /// inside a Tokio runtime.
    pub fn connect(
        cfg: &PositionConfig,
        clock: Clock,
        calendar: Option<Arc<PositionCalendar>>,
    ) -> (Self, Vec<JoinHandle<()>>) {
        let runtime = cfg.quote_channel().to_runtime(crate::ROLE, SHARD_ID_NONE);
        let slots = runtime.slot_count.max(1);
        let channel = RedundantChannel::new(
            ChannelId::new_v4(),
            Arc::new(TcpTransport::new(cfg.quote.addr.clone())),
            runtime,
            None,
            None,
        );
        let mut tasks: Vec<JoinHandle<()>> = (0..slots)
            .map(|i| tokio::spawn(run_reconnect_loop(channel.clone(), i)))
            .collect();
        info!(
            "position.quote: client.started addr=\"{}\" slots={slots} timeout.ms={} calendar={}",
            cfg.quote.addr,
            cfg.quote.request_timeout_ms,
            calendar.is_some()
        );
        let calendar = calendar.map(|calendar| CalendarAsk {
            calendar,
            clock,
            last_us: Mutex::new(None),
        });
        let inner = Arc::new(Inner {
            channel,
            next_id: AtomicU64::new(1),
            timeout: Duration::from_millis(cfg.quote.request_timeout_ms) + REPLY_GRACE,
            calendar,
        });
        if inner.calendar.is_some() {
            tasks.push(tokio::spawn(ask_calendar(
                inner.clone(),
                Duration::from_millis(cfg.quote.poll_interval_ms.max(1)),
            )));
        }
        (Self { inner }, tasks)
    }
}

#[async_trait]
impl QuoteSource for QuoteServiceClient {
    fn name(&self) -> &'static str {
        "service"
    }

    async fn fetch(&self, symbols: &[QuoteSymbol]) -> Result<QuoteResponse, QuoteError> {
        self.inner.fetch(symbols).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kunlun_common::quote::{QuoteSnapshot, QuoteStatus};
    use kunlun_common::redundant_tcp_server::{InboundPayload, RedundantTcpServer};
    use kunlun_common::uds_mux_protocol::{STATUS_ERR, STATUS_OK};
    use tokio::sync::mpsc;

    fn free_port() -> u16 {
        std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    }

    fn config(port: u16) -> PositionConfig {
        let mut cfg = PositionConfig::default();
        cfg.quote.enabled = true;
        cfg.quote.addr = format!("127.0.0.1:{port}");
        cfg.quote.request_timeout_ms = 500;
        cfg
    }

    /// Stand-in quote service: answers 600519 at 1710.00, everything else unknown; a request for
    /// "ERR" is refused and a request for "MUTE" is never answered.
    async fn fake_service(port: u16) -> RedundantTcpServer {
        let (tx, mut rx) = mpsc::channel::<InboundPayload>(64);
        let server = RedundantTcpServer::bind(&format!("127.0.0.1:{port}"), tx, 1, 5, "quote   ")
            .await
            .unwrap();
        tokio::spawn(async move {
            while let Some(p) = rx.recv().await {
                let req = QuoteRequest::decode(&p.payload).unwrap();
                assert_eq!(req.client, "position");
                if req.symbols.iter().any(|s| s.symbol == "MUTE") {
                    let _ = p.committer.commit(p.seq).await;
                    continue;
                }
                if req.symbols.iter().any(|s| s.symbol == "ERR") {
                    let _ = p.committer.commit_with_reply(p.seq, STATUS_ERR, b"not today").await;
                    continue;
                }
                let mut resp = QuoteResponse {
                    request_id: req.request_id,
                    ..QuoteResponse::default()
                };
                for s in req.symbols {
                    if s.symbol == "600519" {
                        resp.quotes.push(QuoteSnapshot {
                            market: s.market,
                            symbol: s.symbol,
                            trading_day: 20261030,
                            last: Some("1710.00".into()),
                            bid: None,
                            ask: None,
                            prev_close: Some("1700.00".into()),
                            close: None,
                            ts_us: 7,
                            status: QuoteStatus::Normal,
                            ..QuoteSnapshot::default()
                        });
                    } else {
                        resp.unknown.push(s);
                    }
                }
                let _ = p
                    .committer
                    .commit_with_reply(p.seq, STATUS_OK, &resp.encode().unwrap())
                    .await;
            }
        });
        server
    }

    #[tokio::test]
    async fn requests_and_answers_over_k18() {
        let port = free_port();
        let (client, loops) = QuoteServiceClient::connect(&config(port), crate::engine::actor::system_clock(), None);
        assert_eq!(client.name(), "service");
        let sym = |s: &str| QuoteSymbol {
            market: 2,
            symbol: s.into(),
        };
        // Nothing listening yet: the fetch fails.
        assert!(matches!(
            client.fetch(&[sym("600519")]).await,
            Err(QuoteError::Unavailable(_))
        ));
        let _server = fake_service(port).await;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        let resp = loop {
            match client.fetch(&[sym("600519"), sym("000001")]).await {
                Ok(r) => break r,
                Err(e) => {
                    assert!(tokio::time::Instant::now() < deadline, "never connected: {e}");
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            }
        };
        assert_eq!(resp.quotes.len(), 1);
        assert_eq!(resp.quotes[0].last.as_deref(), Some("1710.00"));
        assert_eq!(resp.unknown, vec![sym("000001")]);
        // Request ids move on.
        let again = client.fetch(&[sym("600519")]).await.unwrap();
        assert!(again.request_id > resp.request_id);
        // A refusal carries the service's reason.
        let err = client.fetch(&[sym("ERR")]).await.unwrap_err();
        assert!(
            matches!(&err, QuoteError::Unavailable(e) if e.contains("not today")),
            "{err}"
        );
        // No answer: the channel gives up after the timeout.
        let began = tokio::time::Instant::now();
        assert!(client.fetch(&[sym("MUTE")]).await.is_err());
        assert!(began.elapsed() >= Duration::from_millis(500));
        for l in loops {
            l.abort();
        }
    }
}
