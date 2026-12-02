//! kunlun-quote: market data service of the Order Host.
//!
//! The quote service keeps the symbols its subscribers need, fetches their data on a schedule,
//! and pushes every new or changed value to them. Subscribers are kunlun-order (`order-cna`,
//! K19), kunlun-position (`position`, K18), kunlun-gateway (`gateway`, K22) and kunlun-account
//! (`account`, K30, the trading calendar alone); a subscription lasts until the subscriber
//! removes it, and a subscriber declares its complete set with `sync` whenever it reconnects. A
//! subscriber that declares the `calendar` feature also receives the A-share trading calendar
//! this service keeps. kunlun-system reads the calendar's status with admin queries (`0x1A`,
//! K31). The contracts and the subscriber side live in [`kunlun_common::quote`].
//!
//! ```text
//! subscribers ─[0x15] sync / add / remove / list, [0x14] query─► listener ─► registry
//!             ◄─[0x16] pushed bars, notices and calendars, numbered per session─ push hub
//! kunlun-system ─[0x1A] admin query─► listener ─► calendar status
//! markets/cna: schedule ─► chain of sources (K-line endpoints: Tencent, Eastmoney, Sina | files) ─► normalize ─► bar state ─► push hub
//! calendar: SSE notices + SZSE months ─► store ─► effective calendar ─► A-share module, push hub
//! instrument master: lists (Eastmoney | Sina | files) + ex-dividend list ─► rows ─► store ─► push hub
//! ```
//!
//! With `[markets.cna.instruments] enabled = true` the service also builds the daily A-share
//! instrument master (商品档) every trading day before the open, keeps the newest ready days in
//! its store for kunlun-data to read, and pushes each version to the subscribers that declare the
//! `instruments` feature ([`markets::cna::instruments`]).
//!
//! A-shares are served as 5-minute bars: the schedule spreads one request per symbol over each
//! cycle (5, 10 or 15 minutes) inside the trading sessions, sweeps once more after the lunch
//! break and the close, and never sends more than one request per `min_interval_ms`. A bar
//! counts as complete 30 seconds after its end by the source's clock.
//!
//! Modules:
//!
//! | Module | Responsibility |
//! |---|---|
//! | [`app`] | Startup, shutdown, command line, and exit codes |
//! | [`calendar`] | The A-share trading calendar: its versions in the store, the import of the holiday file, the crawler of the exchange notices with its schedule and retries, the decisions, the alerts, the effective calendar served to the A-share module, `/admin/calendar` |
//! | [`config`] | `quote.toml` structure and validation |
//! | [`core`] | Parts shared by every market: subscription registry, push hub, the listener's worker, administration, the clock, the [`core::module::MarketModule`] interface |
//! | [`markets`] | Market modules: A-shares ([`markets::cna`]: schedule, calendar, sources, bar state, breaker, fetch task, the daily instrument master), FX ([`markets::fx`]) |
//! | [`metrics`] | Counters and the Prometheus output |
//! | [`probe`] | `--probe-only`: one request to every source of the chain |
//! | [`store`] | The store of subscriptions, subscribers, bars, the fetch log, the trading calendar's rows and the instrument master: MySQL or SQLite, the local buffer and its replay, the subcommands |

pub mod app;
pub mod calendar;
pub mod config;
pub mod core;
pub mod markets;
pub mod metrics;
pub mod probe;
pub mod store;

/// Role label (8 characters) used by this service on envelope handshakes and system connections.
pub const ROLE: &str = "quote   ";

/// Service name used in logs and on system connections.
pub const SERVICE_NAME: &str = "kunlun-quote";

#[cfg(test)]
mod tests {
    #[test]
    fn role_is_eight_characters() {
        assert_eq!(super::ROLE.len(), 8);
    }
}
