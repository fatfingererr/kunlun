//! Quotes: where marks come from when the quote service (or a quotes file) is configured.
//!
//! ```text
//! engine: fills, rollovers, watchlist file ─► PollTracker ─watch─► PollList
//!   [quote] source = "subscribe" (default):
//!     QuoteSubscriber: PollList = the subscribed set ─K18 [0x15] sync / add / remove─► quote service
//!       quote service ─[0x16] bars and notices─► one QuoteSnapshot per symbol (with fresh_until_us)
//!       ─► QuoteSource::subscribe() ─► QuotePoller (no timed fetch) ─┐
//!   [quote] source = "service" / "file", every poll_interval_ms:     │
//!     QuotePoller: chunks of max_symbols_per_request ─► QuoteSource::fetch (request_timeout_ms each)
//!       ├► QuoteServiceClient: K18 [0x14][QuoteRequest JSON] ─send_request─► quote service ─► QuoteResponse JSON
//!       ├► FileQuoteSource: quotes file, reloaded when it changes
//!       └► NullQuoteSource: nothing (quotes disabled)                │
//!   ─► QuoteUpdate (valid snapshots of symbols on the list, unknown symbols) ─► engine quote lane
//! engine: mark_price_of ─► MarkBoard quote / previous close / official close ─► moved marks
//!         mark the holders dirty for the export to kunlun-data
//! [calendar] source = "quote": the trading calendar of the target day on the same connection
//!   subscribe: features ["calendar"] ─► calendar after the answers, pushed on every change ─┐
//!   service:   calendar: true on the first query and every 60 s ─► the answer's calendar ───┤
//!   ─► PositionCalendar::apply (not through the engine): swapped at once, cached on disk ◄───┘
//! ```
//!
//! - A quote is the mark while it is fresh: until the deadline it carries (`fresh_until_us`, which
//!   the quote service derives from its fetch schedule, so it covers the lunch break, the night and
//!   non-trading days), or, without one, for `[quote] stale_ms` after it was received. A quote
//!   reported `stale` never is. A symbol without a fresh quote falls back to its last trade, then
//!   its previous close. Fills, the ledger, and the export never wait for quotes.
//! - A failed or slow request of a polling source only affects its own chunk: the other chunks of
//!   the poll still run, the failure is counted, and the log follows a [`PeerDownThrottle`] (one
//!   warning, then an error once the source stays down, then one line when it recovers).
//! - With `[quote] enabled = false` nothing is fetched, but the poll list is still kept and shown
//!   by `/admin/quote/watchlist`.
//! - The subscription also hands the high and low of every bar pushed for a symbol of the list to
//!   the engine's quote lane ([`QuoteUpdate::bars`]), for the symbol's price range of the bar's
//!   trading day ([`crate::engine::mark::MarkBoard::on_bar`]); kunlun-data's bars of the day
//!   ([`crate::bars`]) fill in the bars of the day before the subscription received any.
//!
//! | Module | Responsibility |
//! |---|---|
//! | [`poll_list`] | [`poll_list::PollTracker`] and the [`poll_list::PollList`] it publishes; the watchlist file |
//! | [`poller`] | [`poller::QuotePoller`]: the polling task, chunking, timeouts, failure counting; hands pushed quotes on |
//! | [`subscriber`] | [`subscriber::QuoteSubscriber`]: the poll list subscribed at the quote service, pushed bars and notices turned into quotes |
//! | [`file`] | [`file::FileQuoteSource`]: quotes from a file (development and tests) |
//! | [`client`] | [`client::QuoteServiceClient`]: K18 `0x14` queries to the quote service |
//!
//! [`PeerDownThrottle`]: kunlun_common::peer_down_throttle::PeerDownThrottle

pub mod client;
pub mod file;
pub mod poll_list;
pub mod poller;
pub mod subscriber;

use std::sync::Arc;

use async_trait::async_trait;
use kunlun_common::quote::{QuoteResponse, QuoteSnapshot, QuoteSymbol};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use crate::config::{PositionConfig, QuoteSourceKind};
use crate::engine::actor::Clock;
use crate::engine::mark::DayBar;
use crate::metrics::PositionMetrics;
use crate::targets::PositionCalendar;

pub use poller::PollerStats;
pub use subscriber::SubscriptionHandle;

/// Client name in every request.
pub const CLIENT: &str = "position";

/// Why a fetch failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum QuoteError {
    /// The source cannot be reached or refused the request.
    #[error("quote source unavailable: {0}")]
    Unavailable(String),
    /// No answer within the request timeout.
    #[error("no answer within {0} ms")]
    Timeout(u64),
    /// The answer is not a usable response.
    #[error("invalid answer: {0}")]
    Invalid(String),
}

/// Where quotes come from.
#[async_trait]
pub trait QuoteSource: Send + Sync {
    /// Short name for logs and the administration interface.
    fn name(&self) -> &'static str;

    /// The latest quotes of `symbols` (at most `MAX_QUOTE_SYMBOLS`).
    async fn fetch(&self, symbols: &[QuoteSymbol]) -> Result<QuoteResponse, QuoteError>;

    /// Quotes the source sends on its own, when it offers them (taken once); they are applied
    /// like polled ones. A source without pushes returns `None`.
    fn subscribe(&self) -> Option<mpsc::Receiver<QuoteResponse>> {
        None
    }

    /// Whether the poller fetches the poll list every `poll_interval_ms`; a source that pushes
    /// every change itself returns `false` and is never polled.
    fn polls(&self) -> bool {
        true
    }
}

/// The source of a disabled quote configuration: every symbol is unknown.
#[derive(Debug, Default, Clone, Copy)]
pub struct NullQuoteSource;

#[async_trait]
impl QuoteSource for NullQuoteSource {
    fn name(&self) -> &'static str {
        "none"
    }

    async fn fetch(&self, symbols: &[QuoteSymbol]) -> Result<QuoteResponse, QuoteError> {
        Ok(QuoteResponse {
            request_id: 0,
            unknown: symbols.to_vec(),
            ..QuoteResponse::default()
        })
    }
}

/// Quotes and bars handed to the engine on its quote lane.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct QuoteUpdate {
    /// Valid snapshots of requested symbols.
    pub quotes: Vec<QuoteSnapshot>,
    /// Requested symbols the source does not know.
    pub unknown: Vec<QuoteSymbol>,
    /// Bars of the symbols' trading days, for their price ranges: pushed by the subscription, or
    /// read from kunlun-data ([`crate::bars`]).
    pub bars: Vec<DayBar>,
}

/// What the engine shows about quotes while they are received.
#[derive(Clone)]
pub struct QuoteLink {
    /// Name of the source.
    pub source: &'static str,
    /// `[quote] poll_interval_ms` of a polling source; `None` when the source pushes.
    pub poll_interval_ms: Option<u64>,
    /// The poller's statistics.
    pub stats: Arc<PollerStats>,
    /// The subscription at the quote service (`source = "subscribe"`).
    pub subscription: Option<SubscriptionHandle>,
}

/// The quote source `[quote]` configures, with what runs it.
pub struct OpenSource {
    /// The source.
    pub source: Arc<dyn QuoteSource>,
    /// The subscription at the quote service, for the administration interface.
    pub subscription: Option<SubscriptionHandle>,
    /// Connection tasks (the K18 channel's reconnect loops, the subscription task); abort them on
    /// shutdown.
    pub tasks: Vec<JoinHandle<()>>,
}

/// Open the source `[quote]` configures; a subscription follows the poll list published on
/// `list` and hands the bars it is pushed to `bars` (the engine's quote lane). A quote service
/// source keeps `calendar` (`[calendar] source = "quote"`) with kunlun-quote's trading calendar;
/// the quotes file carries none. Must run inside a Tokio runtime for the quote service sources.
pub fn open_source(
    cfg: &PositionConfig,
    clock: Clock,
    metrics: Arc<PositionMetrics>,
    list: watch::Receiver<Arc<poll_list::PollList>>,
    calendar: Option<Arc<PositionCalendar>>,
    bars: Option<mpsc::Sender<QuoteUpdate>>,
) -> OpenSource {
    let plain = |source: Arc<dyn QuoteSource>, tasks| OpenSource {
        source,
        subscription: None,
        tasks,
    };
    if !cfg.quote.enabled {
        return plain(Arc::new(NullQuoteSource), Vec::new());
    }
    match cfg.quote.source {
        QuoteSourceKind::Subscribe => {
            let (subscriber, tasks) = subscriber::QuoteSubscriber::start(cfg, list, metrics, clock, calendar, bars);
            let subscription = Some(subscriber.handle());
            OpenSource {
                source: Arc::new(subscriber),
                subscription,
                tasks,
            }
        }
        QuoteSourceKind::File => plain(
            Arc::new(file::FileQuoteSource::new(
                cfg.quote_file_path(),
                cfg.all_market_params(),
                clock,
            )),
            Vec::new(),
        ),
        QuoteSourceKind::Service => {
            let (client, tasks) = client::QuoteServiceClient::connect(cfg, clock, calendar);
            plain(Arc::new(client), tasks)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn null_source_knows_nothing() {
        let s = NullQuoteSource;
        let symbols = vec![QuoteSymbol {
            market: 2,
            symbol: "600519".into(),
        }];
        let r = s.fetch(&symbols).await.unwrap();
        assert!(r.quotes.is_empty());
        assert_eq!(r.unknown, symbols);
        assert_eq!(s.name(), "none");
        assert!(s.subscribe().is_none());
        assert!(s.polls());
        let cfg = PositionConfig::default();
        let tracker = poll_list::PollTracker::new(poll_list::PollSettings::default(), &Default::default());
        let opened = open_source(
            &cfg,
            crate::engine::actor::system_clock(),
            Arc::new(PositionMetrics::default()),
            tracker.subscribe(),
            None,
            None,
        );
        assert_eq!(opened.source.name(), "none", "quotes are disabled by default");
        assert!(opened.tasks.is_empty() && opened.subscription.is_none());
    }

    #[tokio::test]
    async fn a_subscription_is_never_polled() {
        let mut cfg = PositionConfig::default();
        cfg.quote.enabled = true;
        cfg.quote.addr = "127.0.0.1:1".to_string();
        let tracker = poll_list::PollTracker::new(poll_list::PollSettings::default(), &Default::default());
        let opened = open_source(
            &cfg,
            crate::engine::actor::system_clock(),
            Arc::new(PositionMetrics::default()),
            tracker.subscribe(),
            None,
            None,
        );
        assert_eq!(opened.source.name(), "subscribe");
        assert!(!opened.source.polls());
        assert!(opened.source.subscribe().is_some());
        assert!(opened.source.subscribe().is_none(), "the pushes are taken once");
        let status = opened.subscription.as_ref().unwrap().status();
        assert_eq!(
            (status["subscriber"].as_str(), status["addr"].as_str()),
            (Some("position"), Some("127.0.0.1:1"))
        );
        // Nothing is known yet: a fetch answers nothing.
        let r = opened
            .source
            .fetch(&[QuoteSymbol {
                market: 2,
                symbol: "600519".into(),
            }])
            .await
            .unwrap();
        assert!(r.quotes.is_empty() && r.unknown.is_empty());
        for t in opened.tasks {
            t.abort();
        }
    }
}
