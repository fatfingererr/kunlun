//! [`ScriptedBars`]: a source for tests. Each request takes the next outcome queued for its
//! symbol, else the next one queued for any symbol, else the answer of the fallback function
//! (given the request and the clock). Every request is recorded with its time, so a test can
//! check what was asked for and when. An optional delay holds answers back (a slow source). Its
//! name (`scripted` unless set; the name of a kind lets that kind's settings apply), bar limit and
//! the exchanges it serves can be chosen, so that several of them can stand for a chain of
//! sources and for the exchange source.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use kunlun_common::market::Exchange;

use super::{BarFetch, CnaBarSource, FetchOutcome};
use crate::core::clock::Clock;

/// Fallback answer of a [`ScriptedBars`]: the request and the clock's time.
pub type Responder = Box<dyn Fn(&BarFetch, i64) -> FetchOutcome + Send + Sync>;

/// How long a [`ScriptedBars`] takes to answer a request.
pub type Delay = Box<dyn Fn(&BarFetch) -> Duration + Send + Sync>;

/// One recorded request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    /// When it was made (UTC unix microseconds, by the source's clock).
    pub at_us: i64,
    /// The request.
    pub req: BarFetch,
}

/// A scripted source.
pub struct ScriptedBars {
    name: &'static str,
    max_bars: Option<u32>,
    exchanges: Option<Vec<Exchange>>,
    clock: Clock,
    any: Mutex<VecDeque<FetchOutcome>>,
    per_symbol: Mutex<HashMap<String, VecDeque<FetchOutcome>>>,
    fallback: Responder,
    delay: Mutex<Option<Delay>>,
    calls: Mutex<Vec<Call>>,
}

impl ScriptedBars {
    /// A source answering with `fallback` when nothing is queued.
    pub fn new(clock: Clock, fallback: impl Fn(&BarFetch, i64) -> FetchOutcome + Send + Sync + 'static) -> Self {
        Self {
            name: "scripted",
            max_bars: None,
            exchanges: None,
            clock,
            any: Mutex::new(VecDeque::new()),
            per_symbol: Mutex::new(HashMap::new()),
            fallback: Box::new(fallback),
            delay: Mutex::new(None),
            calls: Mutex::new(Vec::new()),
        }
    }

    /// The same source under another name.
    pub fn named(self, name: &'static str) -> Self {
        Self { name, ..self }
    }

    /// The same source serving at most `n` bars per symbol ([`CnaBarSource::max_bars`]).
    pub fn with_max_bars(self, n: u32) -> Self {
        Self {
            max_bars: Some(n),
            ..self
        }
    }

    /// The same source serving the symbols of `exchanges` only ([`CnaBarSource::serves`]).
    pub fn serving(self, exchanges: &[Exchange]) -> Self {
        Self {
            exchanges: Some(exchanges.to_vec()),
            ..self
        }
    }

    /// A source answering "no bars" when nothing is queued.
    pub fn empty(clock: Clock) -> Self {
        Self::new(clock, |_, _| FetchOutcome::Empty { http_status: 200 })
    }

    /// Queue `outcome` for the next request of any symbol.
    pub fn push(&self, outcome: FetchOutcome) {
        if let Ok(mut q) = self.any.lock() {
            q.push_back(outcome);
        }
    }

    /// Queue `outcome` for the next request of `symbol`.
    pub fn push_for(&self, symbol: &str, outcome: FetchOutcome) {
        if let Ok(mut q) = self.per_symbol.lock() {
            q.entry(symbol.to_string()).or_default().push_back(outcome);
        }
    }

    /// Answer every later request only after `delay(request)` (by the Tokio clock).
    pub fn set_delay(&self, delay: impl Fn(&BarFetch) -> Duration + Send + Sync + 'static) {
        if let Ok(mut d) = self.delay.lock() {
            *d = Some(Box::new(delay));
        }
    }

    /// Every request so far.
    pub fn calls(&self) -> Vec<Call> {
        self.calls.lock().map(|c| c.clone()).unwrap_or_default()
    }

    /// Requests so far for `symbol`.
    pub fn calls_for(&self, symbol: &str) -> Vec<Call> {
        self.calls().into_iter().filter(|c| c.req.symbol == symbol).collect()
    }
}

#[async_trait]
impl CnaBarSource for ScriptedBars {
    fn name(&self) -> &'static str {
        self.name
    }

    fn max_bars(&self) -> Option<u32> {
        self.max_bars
    }

    fn serves(&self, exchange: Exchange) -> bool {
        self.exchanges.as_ref().is_none_or(|list| list.contains(&exchange))
    }

    async fn fetch(&self, req: &BarFetch) -> FetchOutcome {
        let now = self.clock.now_us();
        if let Ok(mut c) = self.calls.lock() {
            c.push(Call {
                at_us: now,
                req: req.clone(),
            });
        }
        let wait = self
            .delay
            .lock()
            .ok()
            .and_then(|d| d.as_ref().map(|f| f(req)))
            .unwrap_or_default();
        if !wait.is_zero() {
            tokio::time::sleep(wait).await;
        }
        let queued = self
            .per_symbol
            .lock()
            .ok()
            .and_then(|mut q| q.get_mut(&req.symbol).and_then(VecDeque::pop_front))
            .or_else(|| self.any.lock().ok().and_then(|mut q| q.pop_front()));
        queued.unwrap_or_else(|| (self.fallback)(req, now))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kunlun_common::market::Exchange;

    #[tokio::test]
    async fn queues_then_fallback_and_records_calls() {
        let src = ScriptedBars::new(Clock::from_fn(|| 5), |req, now| FetchOutcome::Anomaly {
            kind: super::super::AnomalyKind::Status(503),
            http_status: 503,
            detail: format!("{}@{now}", req.symbol),
        });
        let req = |s: &str| BarFetch {
            symbol: s.into(),
            exchange: Exchange::Sse,
            period_s: 300,
            datalen: 3,
            timeout_ms: 5_000,
        };
        src.push(FetchOutcome::Empty { http_status: 200 });
        src.push_for("600519", FetchOutcome::Unknown { http_status: 200 });
        assert_eq!(
            src.fetch(&req("600519")).await,
            FetchOutcome::Unknown { http_status: 200 }
        );
        assert_eq!(
            src.fetch(&req("600519")).await,
            FetchOutcome::Empty { http_status: 200 }
        );
        assert!(
            matches!(src.fetch(&req("000001")).await, FetchOutcome::Anomaly { ref detail, .. } if detail == "000001@5")
        );
        assert_eq!(src.calls().len(), 3);
        assert_eq!(src.calls_for("600519").len(), 2);
        assert_eq!(src.calls()[0].at_us, 5);
        assert_eq!(
            ScriptedBars::empty(Clock::from_fn(|| 0)).fetch(&req("x")).await,
            FetchOutcome::Empty { http_status: 200 }
        );
        assert_eq!((src.name(), src.max_bars()), ("scripted", None));
        let other = ScriptedBars::empty(Clock::from_fn(|| 0))
            .named("backup")
            .with_max_bars(100);
        assert_eq!((other.name(), other.max_bars()), ("backup", Some(100)));
        assert!(other.serves(Exchange::Szse), "every exchange unless told otherwise");
        let sse = ScriptedBars::empty(Clock::from_fn(|| 0))
            .named("sse")
            .serving(&[Exchange::Sse]);
        assert!(sse.serves(Exchange::Sse) && !sse.serves(Exchange::Szse));
    }
}
