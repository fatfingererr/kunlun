//! `quote.toml` configuration.
//!
//! Every section has defaults; missing sections or fields fall back to them. Unknown fields are
//! rejected, so a typo cannot silently apply a default.
//!
//! ```toml
//! [quote]
//! data_dir = "data/quote"
//! instruments = "../instruments.toml"     # symbol checks, exchange and price scale; "" = none
//!
//! [listener]                              # K18 (position), K19 (order), K22 (gateway), K30 (account), K31 (system)
//! bind = "0.0.0.0:9130"
//! allowed_peers = ["127.0.0.1", "${KUNLUN_PROXY_HOST:-127.0.0.1}", "${KUNLUN_GATEWAY_HOST:-127.0.0.1}"]
//! queue_capacity = 4096
//!
//! [admin]
//! bind = "127.0.0.1:9131"
//!
//! [registry]                              # subscriptions last until they are removed
//! linger_ms = 0                           # fetching stops this long after the last subscriber left; 0 = next round
//! bulk_remove_warn = 20                   # a sync that removes more symbols than this logs a warning
//! orphan_alert_after_days = 7             # a subscriber without a session for this long is an orphan
//! orphan_auto_remove_after_days = 0       # 0 = orphans are never removed automatically
//!
//! [registry.subscribers.order-cna]        # allowlist: other subscriber names are refused
//! max_symbols = 500
//! tier = 1                                # order within a round: 1 first; default 3 (watchlist 4, lingering 5)
//! [registry.subscribers.position]
//! max_symbols = 500
//! tier = 2
//! [registry.subscribers.gateway]
//! max_symbols = 300
//! tier = 3
//! [registry.subscribers.account]          # K30: no symbols, the trading calendar only
//! max_symbols = 1
//!
//! [hub]
//! session_queue_batches = 256             # pushes queued per subscriber session
//! max_catch_up_bars = 2000                # bars in one catch-up answer
//!
//! [database]                              # MySQL kunlun_quote when configured; a local SQLite file otherwise
//! backend = "${KUNLUN_QUOTE_DB_BACKEND:-sqlite}"
//! host = "${KUNLUN_QUOTE_DB_HOST:-127.0.0.1}"
//! port = ${KUNLUN_QUOTE_DB_PORT:-3306}
//! name = "${KUNLUN_QUOTE_DB_NAME:-kunlun_quote}"
//! user = "${KUNLUN_QUOTE_DB_USER:-kunlun_quote}"
//! password = "${KUNLUN_QUOTE_DB_PASSWORD:-}"  # read only by the mysql backend
//! ssl_mode = "${KUNLUN_QUOTE_DB_SSL_MODE:-required}"
//! sqlite_path = "${KUNLUN_QUOTE_DB_SQLITE_PATH:-./data/quote/quote.sqlite3}"
//! max_connections = 4
//! acquire_timeout_ms = 3000
//! health_check_interval_ms = 5000
//! run_migrations = true
//! migrations_table = "_quote_migrations"
//!
//! [database.buffer]                       # mysql only: local SQLite buffer while MySQL is unreachable
//! enabled = true
//! path = "${KUNLUN_QUOTE_DB_BUFFER_PATH:-./data/quote/quote-buffer.sqlite3}"
//! buffer_after_ms = 10000                 # writes failing this long go to the buffer
//! probe_interval_ms = 5000                # MySQL is probed this often while it is unreachable
//! max_mb = 512                            # beyond this size the buffer takes no more fetch-log rows
//! alert_after_ms = 1800000                # buffering this long logs one error
//!
//! [retention]                             # purged once a day after the close
//! cna_bar_days = 0                        # 0 = bars are kept for good
//! fetch_log_days = 14
//!
//! [markets.cna]                           # same session parameters as order and account
//! enabled = true
//! timezone = "Asia/Shanghai"
//! day_cutoff = "00:00"
//! trading_weekdays = [1, 2, 3, 4, 5]
//! sessions = [
//!   { start = "09:15", end = "09:25", kind = "opening_auction" },
//!   { start = "09:30", end = "11:30", kind = "continuous" },
//!   { start = "13:00", end = "14:57", kind = "continuous" },
//!   { start = "14:57", end = "15:00", kind = "closing_auction" },
//! ]
//! holidays_file = "cna_holidays.txt"      # one YYYY-MM-DD per line, relative to this file
//! watchlist = []                          # fetched even without subscribers
//!
//! [markets.cna.schedule]
//! cycle_s = 300                           # 300, 600 or 900 (a multiple of bar_period_s)
//! bar_period_s = 300
//! settle_s = 30                           # rounds start this long after a bar boundary
//! min_interval_ms = 1000                  # least time between two requests (all symbols)
//! jitter_pct = 20                         # each fetch moves by up to this share of the spacing
//! reserve_pct = 10                        # share of a round kept for retries and first fetches
//! overflow = "stretch"                    # stretch (longer cycle, warning) | reject (refuse beyond capacity)
//! max_symbols = 0                         # 0 = no limit besides overflow
//! initial_bars = 48                       # bars asked for a symbol without history
//! max_datalen = 240                       # most bars asked in one regular or gap request
//! history_bars = 800                      # one-off history fetch of a newly active symbol (store only); 0 = none
//! sweep_delay_s = 30                      # the lunch and close sweeps start this long after 11:30 and 15:00
//! close_sweep_deadline = "15:20"
//! holiday_probe_after = "09:45"
//! holiday_probe_n = 3
//! final_settle_s = 30                     # a bar is complete this long after its end (by the source's clock)
//! lag_tolerance_bars = 3
//!
//! [markets.cna.source]
//! kind = "file"                           # file | scripted | tencent | eastmoney | sina: the primary (rank 0)
//! fallback = []                           # optional ranked fallbacks (a list, or one kind as a string); at most 3
//! request_timeout_ms = 5000               # every source unless its own section sets one
//! history_timeout_ms = 60000              # timeout of one history request (hundreds of bars)
//! user_agent = "kunlun-quote/<version> (+https://github.com/fatfingererr/kunlun)"   # the default; <version> of this crate
//! bars_dir = "bars_fixture"               # kind = "file": {bars_dir}/{symbol}.json, relative to this file
//! follow_clock = true                     # kind = "file": only bars that ended by now
//!
//! [markets.cna.source.tencent]            # an HTTP source's endpoint: no default, required while the source is in the chain
//! base_url = "https://example.invalid/kline"
//! referer = ""                            # empty sends none (the default)
//!
//! [markets.cna.source.eastmoney]
//! base_url = "https://example.invalid/kline"
//! referer = ""
//! request_timeout_ms = 2000               # optional, per source
//!
//! [markets.cna.source.sina]
//! base_url = "https://example.invalid/kline"
//! referer = ""
//!
//! [markets.cna.source.sse]                # the exchange's own bars, never in the chain; required while [markets.cna.revise] is enabled
//! base_url = "https://example.invalid/mink"
//! request_timeout_ms = 5000               # optional, per source
//!
//! [markets.cna.breaker]                   # settings of the breaker each source has
//! trip_after = 3
//! block_statuses = [403, 429, 456]
//! backoff_initial_s = 30
//! backoff_max_s = 600
//!
//! [markets.cna.breaker.eastmoney]         # optional, per kind (tencent, eastmoney, sina): any of the four keys above
//! backoff_initial_s = 300
//! backoff_max_s = 3600
//!
//! [markets.cna.revise]                    # the day's Shanghai bars revised by the exchange after the close
//! enabled = false                         # true needs [markets.cna.source.sse] base_url
//! source = "sse"                          # an exchange source
//! at = "15:20"                            # local time, not before close_sweep_deadline
//! retry_s = 600                           # a failed symbol is asked again this long after its pass
//! give_up_at = "18:00"                    # no attempt starts after this; the day is then failed
//!
//! [markets.cna.instruments]               # daily instrument master (商品档) of trading days
//! enabled = false
//! fetch_at = "08:00"                      # pre-open version (local time)
//! confirm_at = "09:20"                    # confirmation with the source's values; "" = none
//! deadline = "15:00"                      # no retry after this; a day without a version is failed
//! retry_minutes = [1, 2, 4, 8, 15]        # waits before the retries of a failed attempt; the last repeats
//! boards = ["sse_main", "star", "szse_main", "chinext"]   # "bse" adds the Beijing Stock Exchange
//! source = "file"                         # file | eastmoney | sina
//! fallback = "none"                       # pre-open source when the primary fails; "none" = no fallback
//! exdiv = "file"                          # ex-dividend list: file | eastmoney | none
//! min_interval_ms = 1000                  # between two requests of an attempt
//! jitter_pct = 20
//! request_timeout_ms = 5000
//! keep_days = 3                           # ready trading days kept
//! min_rows = 4000                         # fewer rows are not published
//! max_change_pct = 5                      # a larger change of the row count from the previous ready day is logged
//! suspended_codes = []                    # Eastmoney trading status (f292) values of a suspended share
//! rolled_cleared_pct = 90                 # share of rows without a last price that marks the source's new day before the open
//! files_dir = "instruments_fixture"       # "file" sources: clist_{board}.json, exdiv_{YYYYMMDD}.json, industries.json, relative to this file
//! industries = "none"                     # industries of the shares: file | sina | none
//! industries_at = "16:30"                 # local time they are read at, after the deadline
//! industries_days = 7                     # days until they are read again
//!
//! [markets.cna.instruments.eastmoney]     # endpoints: no default, required while a source uses them
//! clist_url = "https://example.invalid/clist"
//! exdiv_url = "https://example.invalid/exdiv"
//! referer = ""                            # empty sends none (the default)
//! exdiv_referer = ""
//!
//! [markets.cna.instruments.sina]
//! node_url = "https://example.invalid/node"
//! tree_url = "https://example.invalid/tree"   # industries = "sina"
//! referer = ""
//!
//! [markets.cna.instruments.limits]        # percentages and trading days without a limit after a listing
//! sse_main = 10
//! szse_main = 10
//! main_risk_warning = 10                  # ST and *ST shares of the main boards
//! star = 20
//! chinext = 20
//! bse = 30
//! ipo_free_days_main = 5
//! ipo_free_days_star = 5
//! ipo_free_days_chinext = 5
//! ipo_free_days_bse = 1
//!
//! [markets.cna.instruments.breaker]       # the primary source's breaker, apart from the bar sources'
//! trip_after = 3
//! block_statuses = [403, 429, 456]
//! backoff_ms = [30000, 600000]
//!
//! [calendar]                              # A-share trading calendar kept by this service
//! enabled = false                         # false: the holiday file alone (the templates turn it on)
//! crawl = true                            # false: import the holiday file and serve, never fetch
//! sse_list_url = "https://example.invalid/list/"   # the three URLs: no default, required while enabled and crawling
//! sse_base_url = "https://example.invalid"          # site the list's relative links resolve against
//! szse_month_url = "https://example.invalid/month?month={month}"
//! user_agent = "kunlun-quote/<version> (trading-calendar; +https://github.com/fatfingererr/kunlun)"   # the default
//! request_timeout_ms = 10000
//! min_interval_ms = 2000                  # between two requests to one host
//! max_list_pages = 2                      # further list pages read when the first lacks a year
//! run_day = 1                             # monthly run, local time of [markets.cna]
//! run_at = "20:30"
//! december_daily_from = 10                # daily from this day of December until next year is applied
//! startup_delay_s = 300
//! auto_apply = "new_year_cross_checked"   # new_year_cross_checked | never
//! provisional_new_year = true             # 1 January of a year without an applied version is closed
//!
//! [admin_query]                           # K31: read-only admin queries (0x1A) of kunlun-system
//! enabled = false                         # false: every query is answered with the error "disabled"
//! clients = ["system"]                    # QuoteAdminQuery.client names allowed; sources still pass [listener] allowed_peers
//!
//! [markets.fx]
//! enabled = false                         # the FX module has only its interface; it cannot be enabled
//!
//! [redundant_channel.overrides.quote_intake]
//! ack_model = "cumulative"
//! ack_batch_size = 16
//! ack_batch_interval_ms = 5
//! ```
//!
//! Relative paths: `[quote] instruments`, `[markets.cna] holidays_file`,
//! `[markets.cna.source] bars_dir` and `[markets.cna.instruments] files_dir` resolve against the
//! directory of this file; `[quote] data_dir`
//! and the database paths against the process working directory. The trading calendar writes its
//! snapshot to `{[quote] data_dir}/calendar/` (`cna.json` and `cna_holidays.generated.txt`).
//!
//! Trading calendar: with `[calendar] enabled = false` the A-share holidays come from
//! `[markets.cna] holidays_file` alone. With `enabled = true` they come from the calendar kept in
//! the store; the holiday file is imported once for each of its years that has no applied version
//! yet, and supplies the years the calendar does not cover. Subscribers that declare the
//! `calendar` feature (order over K19, account over K30) receive the calendar in every control
//! answer and whenever it changes; `0x14` queries ask for it with `calendar: true`;
//! `[admin_query]` lets kunlun-system read its status (`0x1A`, K31), as well as the fetch status.
//!
//! The store is a local SQLite file unless `KUNLUN_QUOTE_DB_BACKEND=mysql` (with
//! `KUNLUN_QUOTE_DB_PASSWORD`) points it at the MySQL database `kunlun_quote`; the password is
//! only required then.
//!
//! Instrument master: with `[markets.cna.instruments] enabled = true` the service builds the
//! day's A-share instrument master on every trading day at `fetch_at` (or at once when it starts
//! later without one), confirms it at `confirm_at`, keeps the newest `keep_days` ready days in
//! the store (`quote_instrument_day`, `quote_cna_instrument`) and pushes each version to the
//! subscribers that declare the `instruments` feature (see
//! [`crate::markets::cna::instruments`]).
//!
//! Sources: `[markets.cna.source] kind` is the primary (rank 0) and `fallback` the ranked fallbacks
//! (rank 1, 2, ...): a chain of distinct kinds, each with its own breaker (see
//! [`crate::markets::cna::runner`]). `file` (the default kind) reads recorded bars from
//! `bars_dir` and reaches no network; `scripted` is a source an in-process test supplies. The
//! vendor kinds read HTTP K-line endpoints: `tencent` serves 5-minute bars that match the
//! exchange's (at most 800 per symbol); `eastmoney` serves the exchange's own 5-minute bars;
//! `sina` builds its bars from periodic snapshots (each bar's open, high and low include the price
//! at the bar start, and the first bar after the midday break includes the 11:30 price), which
//! makes it the last fallback. A source of kind `tencent`, `eastmoney` or `sina` takes its request
//! timeout from its own section when set there, and its breaker settings from
//! `[markets.cna.breaker.<kind>]` over `[markets.cna.breaker]`.
//!
//! Endpoints and the vendor feature: no HTTP source has a default endpoint. A kind of the chain
//! needs `base_url` in its section, `sse` needs it while `[markets.cna.revise]` is enabled, an
//! instrument-master source needs its URL while `[markets.cna.instruments]` is enabled, and the
//! calendar needs the three site URLs while it is enabled and crawls; validation names the
//! missing key. The vendor sources (`tencent`, `eastmoney`, `sina`, and the instrument master's
//! `eastmoney` and `sina` with its `eastmoney` ex-dividend list) are compiled only with the cargo
//! feature [`VENDOR_FEATURE`]; a configuration that uses one in a build without it is refused at
//! startup, naming the feature. The default `User-Agent` names the service, its version and the
//! project ([`DEFAULT_USER_AGENT`]); no `Referer` is sent unless one is configured. Whoever
//! configures an endpoint is responsible for the right to use it.
//!
//! After-close revision: `sse` is the Shanghai Stock Exchange's own 5-minute bars over plain HTTP
//! for Shanghai-listed symbols. It is an exchange source (an authority): never a kind or a
//! fallback of the chain, and a complete bar it gave is never changed by a chain source. With
//! `[markets.cna.revise] enabled = true` the service fetches the day's bars of every Shanghai
//! symbol from it on every trading day at `at`, after the close sweep, and revises, relabels or
//! inserts the day's bars with them (see [`crate::markets::cna::revise`]). The chain serves
//! the session; Shenzhen bars stay as the chain gave them.

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::path::{Path, PathBuf};

use chrono::NaiveTime;
use kunlun_common::config::ShutdownConfig;
use kunlun_common::instrument::{Board, LimitCfg};
use kunlun_common::logging::LoggingConfig;
use kunlun_common::market::params::hhmm;
use kunlun_common::market::trading_calendar::validate::AutoApply;
use kunlun_common::market::{MarketParams, SessionKind, SessionWindow};
use kunlun_common::quote::sub::MAX_SUBSCRIBER_CHARS;
use kunlun_common::quote::MAX_CLIENT_CHARS;
use kunlun_common::redundant_channel_config::RedundantChannelTomlRoot;
use serde::Deserialize;

pub use kunlun_db::config::{DbBackend, Password, SslMode};
use kunlun_db::DbNames;

use crate::markets::cna::schedule::fetch_windows;

/// Label of the listener's inbound channels in `[redundant_channel.overrides]`.
pub const LABEL_INTAKE: &str = "quote_intake";
/// Bar period of the A-share source (5-minute bars).
pub const CNA_BAR_PERIOD_S: u32 = 300;
/// Fetch cycles the A-share schedule accepts.
pub const CNA_CYCLES_S: [u32; 3] = [300, 600, 900];
/// Most bars one regular or gap request of A-shares may ask for (`max_datalen`).
pub const MAX_DATALEN: u32 = 1_000;
/// Most bars the history fetch may ask for (`history_bars`).
pub const MAX_HISTORY_BARS: u32 = 10_000;
/// Default `history_bars`: 800 5-minute bars (about 16.7 trading days), the depth of the
/// shallowest HTTP K-line source (`tencent`), which every HTTP source serves; a request never asks
/// a source for more than it serves.
pub const DEFAULT_HISTORY_BARS: u32 = 800;
/// Most fallbacks after the primary source (`[markets.cna.source] fallback`).
pub const MAX_FALLBACKS: usize = 3;
/// Largest value of the `[retention] *_days` fields (100 years).
pub const MAX_RETENTION_DAYS: u32 = 36_500;
/// Tier of a subscriber whose `[registry.subscribers.<name>]` sets none, and of a subscriber off
/// the allowlist.
pub const DEFAULT_SUBSCRIBER_TIER: u8 = 3;
/// Last tier a subscriber may have: the watchlist's symbols (4) and lingering ones (5) come after.
pub const MAX_SUBSCRIBER_TIER: u8 = 3;
/// Cargo feature that compiles the vendor sources: the `tencent`, `eastmoney` and `sina` K-line
/// adapters and the instrument master's `eastmoney` and `sina` sources with the `eastmoney`
/// ex-dividend list.
pub const VENDOR_FEATURE: &str = "cn-vendor-sources";
/// Whether this build holds the vendor sources ([`VENDOR_FEATURE`]).
pub const VENDOR_SOURCES: bool = cfg!(feature = "cn-vendor-sources");
/// Default `User-Agent` of the HTTP sources: the service, its version and the project.
pub const DEFAULT_USER_AGENT: &str = concat!(
    "kunlun-quote/",
    env!("CARGO_PKG_VERSION"),
    " (+https://github.com/fatfingererr/kunlun)"
);
/// Placeholder of the month in `[calendar] szse_month_url`.
pub const SZSE_MONTH_PLACEHOLDER: &str = "{month}";
/// Default `User-Agent` of the calendar requests: the service, its version, the purpose and the
/// project.
pub const CALENDAR_USER_AGENT: &str = concat!(
    "kunlun-quote/",
    env!("CARGO_PKG_VERSION"),
    " (trading-calendar; +https://github.com/fatfingererr/kunlun)"
);
/// Largest `[calendar] max_list_pages`.
pub const MAX_LIST_PAGES: u32 = 5;
/// Last day of a month `[calendar] run_day` may name (every month has it).
pub const MAX_RUN_DAY: u32 = 28;

/// The whole `quote.toml`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct QuoteConfig {
    /// Service-level settings
    pub quote: QuoteSection,
    /// Listener of control requests and queries
    pub listener: ListenerConfig,
    /// Administration HTTP interface
    pub admin: AdminConfig,
    /// Subscription registry and subscriber allowlist
    pub registry: RegistryConfig,
    /// Push hub
    pub hub: HubConfig,
    /// Bar and subscription store
    pub database: DatabaseConfig,
    /// Retention of stored rows
    pub retention: RetentionConfig,
    /// Market modules
    pub markets: MarketsConfig,
    /// A-share trading calendar
    pub calendar: CalendarConfig,
    /// Read-only admin queries (`0x1A`)
    pub admin_query: AdminQueryConfig,
    /// Logging
    pub logging: LoggingConfig,
    /// Shutdown flow
    pub shutdown: ShutdownConfig,
    /// Reliable channel parameters (defaults + per-label overrides)
    pub redundant_channel: RedundantChannelTomlRoot,
    /// Directory of the configuration file; relative file paths resolve against it
    #[serde(skip)]
    pub base_dir: PathBuf,
}

/// `[quote]`
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct QuoteSection {
    /// Root directory for local files
    pub data_dir: PathBuf,
    /// Instrument file (`[[instrument]]` entries); empty means none
    pub instruments: PathBuf,
    /// Interval (milliseconds) at which counters are written to the log; 0 disables output
    pub metrics_interval_ms: u64,
}

impl Default for QuoteSection {
    fn default() -> Self {
        Self {
            data_dir: PathBuf::from("data/quote"),
            instruments: PathBuf::new(),
            metrics_interval_ms: 10_000,
        }
    }
}

/// `[listener]`: control requests (`0x15`) and queries (`0x14`) of the subscribers, and the admin
/// queries (`0x1A`) of kunlun-system.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ListenerConfig {
    /// Listener address
    pub bind: String,
    /// Source IPs allowed to send; an empty list allows every source
    pub allowed_peers: Vec<IpAddr>,
    /// Queue capacity (payloads) between the listener and its worker
    pub queue_capacity: usize,
}

impl Default for ListenerConfig {
    fn default() -> Self {
        Self {
            bind: "127.0.0.1:9130".into(),
            allowed_peers: vec![IpAddr::from([127, 0, 0, 1])],
            queue_capacity: 4_096,
        }
    }
}

/// `[admin]`
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AdminConfig {
    /// Administration HTTP address; keep it on loopback
    pub bind: String,
}

impl Default for AdminConfig {
    fn default() -> Self {
        Self {
            bind: "127.0.0.1:9131".into(),
        }
    }
}

/// `[registry]`: subscriptions last until they are removed.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RegistryConfig {
    /// How long (milliseconds) a symbol is still fetched after its last subscriber left; 0 stops at
    /// the next round
    pub linger_ms: u64,
    /// A `sync` that removes more symbols than this logs a warning
    pub bulk_remove_warn: usize,
    /// Days without a session after which a subscriber's subscriptions are reported as orphans
    pub orphan_alert_after_days: u32,
    /// Days after which orphans are removed automatically; 0 never removes them
    pub orphan_auto_remove_after_days: u32,
    /// Allowlist of subscriber names with their limits
    pub subscribers: BTreeMap<String, SubscriberConfig>,
}

impl Default for RegistryConfig {
    fn default() -> Self {
        let sub = |max_symbols, tier| SubscriberConfig { max_symbols, tier };
        Self {
            linger_ms: 0,
            bulk_remove_warn: 20,
            orphan_alert_after_days: 7,
            orphan_auto_remove_after_days: 0,
            subscribers: BTreeMap::from([
                ("order-cna".to_string(), sub(500, 1)),
                ("position".to_string(), sub(500, 2)),
                ("gateway".to_string(), sub(300, 3)),
                ("account".to_string(), sub(1, DEFAULT_SUBSCRIBER_TIER)),
            ]),
        }
    }
}

/// `[registry.subscribers.<name>]`
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubscriberConfig {
    /// Most symbols the subscriber may hold
    pub max_symbols: usize,
    /// Tier of the subscriber's symbols in the order of a round, 1 to [`MAX_SUBSCRIBER_TIER`] (1
    /// is fetched first); a symbol takes the smallest tier of its subscribers
    #[serde(default = "default_subscriber_tier")]
    pub tier: u8,
}

fn default_subscriber_tier() -> u8 {
    DEFAULT_SUBSCRIBER_TIER
}

/// `[hub]`
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HubConfig {
    /// Push batches queued per subscriber session; a full queue drops the batch (the subscriber
    /// sees the gap and syncs)
    pub session_queue_batches: usize,
    /// Most bars in one catch-up answer
    pub max_catch_up_bars: usize,
}

impl Default for HubConfig {
    fn default() -> Self {
        Self {
            session_queue_batches: 256,
            max_catch_up_bars: 2_000,
        }
    }
}

/// Owner names of the quote database: log module `quote.db`, variables `KUNLUN_QUOTE_DB_*`.
pub const QUOTE_DB: DbNames = DbNames {
    log: "quote.db",
    env: "KUNLUN_QUOTE_DB",
    program: "kunlun-quote",
};

/// `[database]`: the primary store (MySQL `kunlun_quote` when configured, a local SQLite file
/// otherwise) and, for MySQL, the local buffer used while it is unreachable.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DatabaseConfig {
    /// `sqlite` (default) or `mysql`
    pub backend: DbBackend,
    /// MySQL host
    pub host: String,
    /// MySQL port
    pub port: u16,
    /// MySQL database
    pub name: String,
    /// MySQL user
    pub user: String,
    /// MySQL password; required for the MySQL backend
    pub password: Password,
    /// MySQL encryption
    pub ssl_mode: SslMode,
    /// SQLite file of the `sqlite` backend, relative to the working directory
    pub sqlite_path: PathBuf,
    /// MySQL pool size
    pub max_connections: u32,
    /// Upper bound (milliseconds) for opening a connection, acquiring one, or a health check
    pub acquire_timeout_ms: u64,
    /// Interval (milliseconds) between MySQL health checks while connected
    pub health_check_interval_ms: u64,
    /// Apply pending migrations at startup; `false` only verifies them (exit code 6 when one is
    /// missing)
    pub run_migrations: bool,
    /// Name of the migration bookkeeping table
    pub migrations_table: String,
    /// Local buffer while MySQL is unreachable
    pub buffer: BufferConfig,
}

impl Default for DatabaseConfig {
    fn default() -> Self {
        Self {
            backend: DbBackend::Sqlite,
            host: "127.0.0.1".into(),
            port: 3306,
            name: "kunlun_quote".into(),
            user: "kunlun_quote".into(),
            password: Password::default(),
            ssl_mode: SslMode::Required,
            sqlite_path: PathBuf::from("./data/quote/quote.sqlite3"),
            max_connections: 4,
            acquire_timeout_ms: 3_000,
            health_check_interval_ms: 5_000,
            run_migrations: true,
            migrations_table: "_quote_migrations".into(),
            buffer: BufferConfig::default(),
        }
    }
}

impl DatabaseConfig {
    /// Connection settings of the primary store. A lost MySQL connection is probed again every
    /// `[database.buffer] probe_interval_ms`.
    pub fn connection(&self) -> kunlun_db::DatabaseConfig {
        let probe = self.buffer.probe_interval_ms.max(1);
        kunlun_db::DatabaseConfig {
            backend: self.backend,
            host: self.host.clone(),
            port: self.port,
            name: self.name.clone(),
            user: self.user.clone(),
            password: self.password.clone(),
            ssl_mode: self.ssl_mode,
            sqlite_path: self.sqlite_path.clone(),
            max_connections: self.max_connections,
            acquire_timeout_ms: self.acquire_timeout_ms,
            connect_retry_initial_ms: probe,
            connect_retry_max_ms: probe,
            run_migrations: self.run_migrations,
            health_check_interval_ms: self.health_check_interval_ms,
        }
    }

    /// Connection settings of the local buffer file.
    pub fn buffer_connection(&self) -> kunlun_db::DatabaseConfig {
        kunlun_db::DatabaseConfig {
            backend: DbBackend::Sqlite,
            sqlite_path: self.buffer.path.clone(),
            run_migrations: true,
            ..self.connection()
        }
    }

    /// Whether writes fall back to the local buffer: MySQL with the buffer enabled.
    pub fn buffered(&self) -> bool {
        self.backend == DbBackend::MySql && self.buffer.enabled
    }

    fn validate(&self) -> Result<(), String> {
        self.connection().validate_for(&QUOTE_DB, "[database]")?;
        let t = self.migrations_table.trim();
        if t.is_empty() || !t.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return Err(format!(
                "[database] migrations_table {t:?} must be a non-empty name of letters, digits and '_'"
            ));
        }
        let b = &self.buffer;
        if b.buffer_after_ms == 0 || b.probe_interval_ms == 0 {
            return Err("[database.buffer] buffer_after_ms and probe_interval_ms must be greater than zero".into());
        }
        if self.buffered() {
            if b.path.as_os_str().is_empty() {
                return Err("[database.buffer] path must not be empty while the buffer is enabled".into());
            }
            if b.max_mb == 0 {
                return Err("[database.buffer] max_mb must be greater than zero".into());
            }
        }
        Ok(())
    }
}

/// `[database.buffer]`
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BufferConfig {
    /// Whether writes fall back to the local buffer while MySQL is unreachable
    pub enabled: bool,
    /// SQLite file of the buffer
    pub path: PathBuf,
    /// How long (milliseconds) MySQL writes fail before the buffer takes over
    pub buffer_after_ms: u64,
    /// Interval (milliseconds) between MySQL probes while buffering
    pub probe_interval_ms: u64,
    /// Size limit of the buffer file (MiB): beyond it, fetch-log rows are no longer buffered
    /// (bars and subscriptions always are)
    pub max_mb: u64,
    /// Buffering longer than this (milliseconds) logs an error once
    pub alert_after_ms: u64,
}

impl Default for BufferConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            path: PathBuf::from("./data/quote/quote-buffer.sqlite3"),
            buffer_after_ms: 10_000,
            probe_interval_ms: 5_000,
            max_mb: 512,
            alert_after_ms: 1_800_000,
        }
    }
}

/// `[retention]`: rows purged once a day after the close. Subscriptions are never purged: they
/// last until removed.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RetentionConfig {
    /// Days of bars kept (by bar end); 0 keeps them for good
    pub cna_bar_days: u32,
    /// Days of fetch-log rows kept (by request start)
    pub fetch_log_days: u32,
}

impl Default for RetentionConfig {
    fn default() -> Self {
        Self {
            cna_bar_days: 0,
            fetch_log_days: 14,
        }
    }
}

/// `[markets]`
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MarketsConfig {
    /// A-shares
    pub cna: CnaConfig,
    /// FX
    pub fx: FxConfig,
}

/// `[markets.cna]`
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CnaConfig {
    /// Whether the A-share module runs
    pub enabled: bool,
    /// IANA time zone of the sessions
    pub timezone: String,
    /// Trading-day rollover time (local)
    #[serde(with = "hhmm")]
    pub day_cutoff: NaiveTime,
    /// ISO weekdays on which the market trades
    pub trading_weekdays: Vec<u8>,
    /// Trading sessions (local time)
    pub sessions: Vec<SessionWindow>,
    /// Holiday file (one `YYYY-MM-DD` per line); empty means none
    pub holidays_file: PathBuf,
    /// Symbols fetched even without subscribers
    pub watchlist: Vec<String>,
    /// Fetch schedule
    pub schedule: ScheduleConfig,
    /// Data sources
    pub source: SourceConfig,
    /// Settings of each source's circuit breaker, with per-kind overrides
    pub breaker: SourceBreakers,
    /// Daily revision of the day's bars by an exchange source after the close
    pub revise: ReviseConfig,
    /// Daily instrument master
    pub instruments: InstrumentsConfig,
}

impl Default for CnaConfig {
    fn default() -> Self {
        let p = MarketParams::cna_default();
        Self {
            enabled: true,
            timezone: p.timezone,
            day_cutoff: p.day_cutoff,
            trading_weekdays: p.trading_weekdays,
            sessions: p.sessions,
            holidays_file: PathBuf::from("cna_holidays.txt"),
            watchlist: Vec::new(),
            schedule: ScheduleConfig::default(),
            source: SourceConfig::default(),
            breaker: SourceBreakers::default(),
            revise: ReviseConfig::default(),
            instruments: InstrumentsConfig::default(),
        }
    }
}

impl CnaConfig {
    /// Market parameters of the A-share module: the defaults with this section's time zone,
    /// rollover, weekdays and sessions.
    pub fn market_params(&self) -> MarketParams {
        MarketParams {
            timezone: self.timezone.clone(),
            day_cutoff: self.day_cutoff,
            trading_weekdays: self.trading_weekdays.clone(),
            sessions: self.sessions.clone(),
            ..MarketParams::cna_default()
        }
    }

    fn validate(&self) -> Result<(), String> {
        self.market_params()
            .validate()
            .map_err(|e| format!("[markets.cna] {e}"))?;
        if !self.sessions.iter().any(|w| w.kind == SessionKind::Continuous) {
            return Err("[markets.cna] sessions need at least one continuous session".into());
        }
        if let Some(bad) = self
            .watchlist
            .iter()
            .find(|s| kunlun_common::wire::codec::validate_symbol(s).is_err())
        {
            return Err(format!("[markets.cna] watchlist symbol {bad:?} is not a valid symbol"));
        }
        self.schedule.validate(&self.sessions)?;
        self.source.validate()?;
        self.breaker.validate()?;
        self.revise.validate(self.schedule.close_sweep_deadline)?;
        if self.revise.enabled {
            self.source
                .require(self.revise.source)
                .map_err(|e| format!("[markets.cna.revise] enabled: {e}"))?;
        }
        self.instruments.validate()
    }
}

/// What to do when the active symbols do not fit in one cycle.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Overflow {
    /// Lengthen the effective cycle to whole multiples of `cycle_s` and warn
    #[default]
    Stretch,
    /// Refuse subscriptions beyond the capacity of one cycle
    Reject,
}

/// `[markets.cna.schedule]`
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ScheduleConfig {
    /// Fetch cycle in seconds (300, 600 or 900)
    pub cycle_s: u32,
    /// Bar period of the source in seconds
    pub bar_period_s: u32,
    /// Seconds after a cycle boundary at which a round starts
    pub settle_s: u32,
    /// Least time (milliseconds) between two requests of the market
    pub min_interval_ms: u64,
    /// Each fetch moves by up to this percentage of the spacing
    pub jitter_pct: u8,
    /// Percentage of a round kept for retries and first fetches
    pub reserve_pct: u8,
    /// Behaviour when the active symbols do not fit in one cycle
    pub overflow: Overflow,
    /// Most active symbols; 0 means no limit besides `overflow`
    pub max_symbols: usize,
    /// Bars asked for a symbol without history
    pub initial_bars: u32,
    /// Most bars asked in one regular or gap request
    pub max_datalen: u32,
    /// Bars of the one-off history fetch made when a symbol becomes active and the store does not
    /// hold its history yet (written to the store, never pushed); 0 turns it off. Not bounded by
    /// `max_datalen`; a source holding fewer bars answers with what it has
    pub history_bars: u32,
    /// Seconds after the end of a session at which its sweep round starts
    pub sweep_delay_s: u32,
    /// Local time by which the close sweep is complete, finished or not
    #[serde(with = "hhmm")]
    pub close_sweep_deadline: NaiveTime,
    /// Local time after which a trading day without fresh bars is judged a holiday
    #[serde(with = "hhmm")]
    pub holiday_probe_after: NaiveTime,
    /// Answers needed to judge a holiday
    pub holiday_probe_n: u32,
    /// Seconds after its end (by the source's clock) at which a bar counts as complete
    pub final_settle_s: u32,
    /// Bars the newest bar may lag behind the schedule during a session before the answer is an
    /// anomaly
    pub lag_tolerance_bars: u32,
}

impl Default for ScheduleConfig {
    fn default() -> Self {
        let t = |h, m| NaiveTime::from_hms_opt(h, m, 0).unwrap_or(NaiveTime::MIN);
        Self {
            cycle_s: 300,
            bar_period_s: CNA_BAR_PERIOD_S,
            settle_s: 30,
            min_interval_ms: 1_000,
            jitter_pct: 20,
            reserve_pct: 10,
            overflow: Overflow::Stretch,
            max_symbols: 0,
            initial_bars: 48,
            max_datalen: 240,
            history_bars: DEFAULT_HISTORY_BARS,
            sweep_delay_s: 30,
            close_sweep_deadline: t(15, 20),
            holiday_probe_after: t(9, 45),
            holiday_probe_n: 3,
            final_settle_s: 30,
            lag_tolerance_bars: 3,
        }
    }
}

impl ScheduleConfig {
    fn validate(&self, sessions: &[SessionWindow]) -> Result<(), String> {
        let s = "[markets.cna.schedule]";
        if self.bar_period_s != CNA_BAR_PERIOD_S {
            return Err(format!(
                "{s} bar_period_s must be {CNA_BAR_PERIOD_S} (the source serves 5-minute bars)"
            ));
        }
        if !CNA_CYCLES_S.contains(&self.cycle_s) {
            return Err(format!("{s} cycle_s {} must be one of {CNA_CYCLES_S:?}", self.cycle_s));
        }
        if self.settle_s >= self.cycle_s || self.sweep_delay_s >= self.cycle_s {
            return Err(format!("{s} settle_s and sweep_delay_s must be shorter than cycle_s"));
        }
        if self.min_interval_ms == 0 {
            return Err(format!("{s} min_interval_ms must be greater than zero"));
        }
        if self.jitter_pct > 50 {
            return Err(format!("{s} jitter_pct must be at most 50"));
        }
        if self.reserve_pct >= 100 {
            return Err(format!("{s} reserve_pct must be less than 100"));
        }
        if self.max_datalen == 0
            || self.max_datalen > MAX_DATALEN
            || self.initial_bars == 0
            || self.initial_bars > self.max_datalen
        {
            return Err(format!("{s} need 1 <= initial_bars <= max_datalen <= {MAX_DATALEN}"));
        }
        if self.history_bars != 0 && (self.history_bars < self.initial_bars || self.history_bars > MAX_HISTORY_BARS) {
            return Err(format!(
                "{s} need history_bars = 0 (off) or initial_bars <= history_bars <= {MAX_HISTORY_BARS}"
            ));
        }
        if self.holiday_probe_n == 0 || self.lag_tolerance_bars == 0 {
            return Err(format!("{s} holiday_probe_n and lag_tolerance_bars must be at least 1"));
        }
        let windows = fetch_windows(sessions);
        if let Some(last) = windows.last() {
            if self.close_sweep_deadline <= last.end {
                return Err(format!(
                    "{s} close_sweep_deadline {} must be after the close {}",
                    self.close_sweep_deadline, last.end
                ));
            }
        }
        Ok(())
    }
}

/// Kind of A-share data source.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    /// Tencent's K-line endpoint over HTTPS: 5-minute bars that match the exchange's, at most 800
    /// per symbol (a vendor source, [`VENDOR_FEATURE`])
    Tencent,
    /// Eastmoney's K-line endpoint over HTTPS: the exchange's own 5-minute bars (a vendor source)
    Eastmoney,
    /// Sina's K-line endpoint over HTTPS: 5-minute bars built from periodic snapshots (a vendor
    /// source)
    Sina,
    /// Recorded bars: JSON files of `{day, open, high, low, close, volume}` strings in `bars_dir`
    /// (development, compose, end-to-end tests); reaches no network
    #[default]
    File,
    /// Outcomes supplied by an in-process test (the service cannot build it from a file)
    Scripted,
    /// The Shanghai Stock Exchange's own 5-minute bars over plain HTTP, for Shanghai-listed
    /// symbols only: an exchange source, used after the close (`[markets.cna.revise]`), never in
    /// the chain
    Sse,
}

impl SourceKind {
    /// Every kind.
    pub const ALL: [SourceKind; 6] = [
        SourceKind::Tencent,
        SourceKind::Eastmoney,
        SourceKind::Sina,
        SourceKind::File,
        SourceKind::Scripted,
        SourceKind::Sse,
    ];

    /// Name in the configuration, the logs and the views; a source of the kind carries it
    /// ([`crate::markets::cna::source::CnaBarSource::name`]).
    pub const fn as_str(self) -> &'static str {
        match self {
            SourceKind::Tencent => "tencent",
            SourceKind::Eastmoney => "eastmoney",
            SourceKind::Sina => "sina",
            SourceKind::File => "file",
            SourceKind::Scripted => "scripted",
            SourceKind::Sse => "sse",
        }
    }

    /// The kind whose name is `name`.
    pub fn from_name(name: &str) -> Option<SourceKind> {
        Self::ALL.into_iter().find(|k| k.as_str() == name)
    }

    /// Whether the kind is an HTTP endpoint (`tencent`, `eastmoney`, `sina`, `sse`).
    pub const fn is_http(self) -> bool {
        matches!(
            self,
            SourceKind::Tencent | SourceKind::Eastmoney | SourceKind::Sina | SourceKind::Sse
        )
    }

    /// Whether the kind is a vendor source, compiled only with [`VENDOR_FEATURE`] (`tencent`,
    /// `eastmoney`, `sina`).
    pub const fn is_vendor(self) -> bool {
        matches!(self, SourceKind::Tencent | SourceKind::Eastmoney | SourceKind::Sina)
    }

    /// Whether the kind is an exchange source, an authority: its complete bars are never changed
    /// by a source of the chain, and it never is one (`sse`).
    pub const fn is_authority(self) -> bool {
        matches!(self, SourceKind::Sse)
    }

    /// Whether `name` names an exchange source ([`Self::is_authority`]); stored bars carry it.
    pub fn is_authority_name(name: &str) -> bool {
        Self::from_name(name).is_some_and(SourceKind::is_authority)
    }
}

/// `fallback = "sina"` or `fallback = ["eastmoney", "sina"]`.
mod source_kinds {
    use std::fmt;

    use serde::de::{self, IntoDeserializer, SeqAccess, Visitor};
    use serde::{Deserialize, Deserializer};

    use super::SourceKind;

    struct Kinds;

    impl<'de> Visitor<'de> for Kinds {
        type Value = Vec<SourceKind>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a source kind or a list of source kinds")
        }

        fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
            SourceKind::deserialize(v.into_deserializer()).map(|k| vec![k])
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            let mut out = Vec::new();
            while let Some(k) = seq.next_element::<SourceKind>()? {
                out.push(k);
            }
            Ok(out)
        }
    }

    /// Deserializes one kind as a string or several as a list, in rank order.
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<SourceKind>, D::Error> {
        d.deserialize_any(Kinds)
    }
}

/// `[markets.cna.source.tencent]`
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TencentEndpoint {
    /// K-line endpoint; no default, required while the source is in the chain
    pub base_url: String,
    /// `Referer` header; empty (the default) sends none
    pub referer: String,
    /// Timeout (milliseconds) of one request to this source; absent = `[markets.cna.source]
    /// request_timeout_ms`
    pub request_timeout_ms: Option<u64>,
}

/// `[markets.cna.source.eastmoney]`
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EastmoneyEndpoint {
    /// K-line endpoint; no default, required while the source is in the chain
    pub base_url: String,
    /// `Referer` header; empty (the default) sends none
    pub referer: String,
    /// Timeout (milliseconds) of one request to this source; absent = `[markets.cna.source]
    /// request_timeout_ms`
    pub request_timeout_ms: Option<u64>,
}

/// `[markets.cna.source.sina]`
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SinaEndpoint {
    /// K-line endpoint; no default, required while the source is in the chain
    pub base_url: String,
    /// `Referer` header; empty (the default) sends none
    pub referer: String,
    /// Timeout (milliseconds) of one request to this source; absent = `[markets.cna.source]
    /// request_timeout_ms`
    pub request_timeout_ms: Option<u64>,
}

/// `[markets.cna.source.sse]`
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SseEndpoint {
    /// 5-minute bar endpoint; the six digits of the symbol follow as a path segment. No default,
    /// required while `[markets.cna.revise]` is enabled or a command fetches from this source
    pub base_url: String,
    /// Timeout (milliseconds) of the connection to this source; absent = `[markets.cna.source]
    /// request_timeout_ms`. Each request is bounded by `history_timeout_ms`
    pub request_timeout_ms: Option<u64>,
}

/// `[markets.cna.source]`: the chain of sources, the primary (rank 0) and the ranked fallbacks.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SourceConfig {
    /// Primary source kind (rank 0)
    pub kind: SourceKind,
    /// Ranked fallbacks (rank 1, 2, ...): a request the source before fails (transport, HTTP
    /// status, blocking, unreadable answer), or cannot take while its breaker is open, goes on to
    /// the next one whose breaker lets it; one kind as a string or a list, distinct kinds other
    /// than `kind`, at most [`MAX_FALLBACKS`]; absent = none
    #[serde(deserialize_with = "source_kinds::deserialize")]
    pub fallback: Vec<SourceKind>,
    /// Timeout (milliseconds) of one request; a source's own section may set its own
    pub request_timeout_ms: u64,
    /// Timeout (milliseconds) of one history request (`[markets.cna.schedule] history_bars`)
    pub history_timeout_ms: u64,
    /// `User-Agent` header of the HTTP sources (default [`DEFAULT_USER_AGENT`])
    pub user_agent: String,
    /// Endpoint of the `tencent` source
    pub tencent: TencentEndpoint,
    /// Endpoint of the `eastmoney` source
    pub eastmoney: EastmoneyEndpoint,
    /// Endpoint of the `sina` source
    pub sina: SinaEndpoint,
    /// Endpoint of the `sse` source (`[markets.cna.revise]`; never in the chain)
    pub sse: SseEndpoint,
    /// Directory of the `file` source (`{bars_dir}/{symbol}.json`)
    pub bars_dir: PathBuf,
    /// `file` source: return only bars that ended by now
    pub follow_clock: bool,
}

impl Default for SourceConfig {
    fn default() -> Self {
        Self {
            kind: SourceKind::File,
            fallback: Vec::new(),
            request_timeout_ms: 5_000,
            history_timeout_ms: 60_000,
            user_agent: DEFAULT_USER_AGENT.into(),
            tencent: TencentEndpoint::default(),
            eastmoney: EastmoneyEndpoint::default(),
            sina: SinaEndpoint::default(),
            sse: SseEndpoint::default(),
            bars_dir: PathBuf::from("bars_fixture"),
            follow_clock: true,
        }
    }
}

impl SourceConfig {
    /// The chain: the primary, then the fallbacks in rank order.
    pub fn kinds(&self) -> Vec<SourceKind> {
        std::iter::once(self.kind)
            .chain(self.fallback.iter().copied())
            .collect()
    }

    /// Endpoint URL and `Referer` of an HTTP kind (`sse` sends none); `None` for the others.
    pub fn endpoint(&self, kind: SourceKind) -> Option<(&str, &str)> {
        match kind {
            SourceKind::Tencent => Some((&self.tencent.base_url, &self.tencent.referer)),
            SourceKind::Eastmoney => Some((&self.eastmoney.base_url, &self.eastmoney.referer)),
            SourceKind::Sina => Some((&self.sina.base_url, &self.sina.referer)),
            SourceKind::Sse => Some((&self.sse.base_url, "")),
            SourceKind::File | SourceKind::Scripted => None,
        }
    }

    /// The request timeout (milliseconds) a source of `kind` sets in its own section, if any.
    fn own_timeout(&self, kind: SourceKind) -> Option<u64> {
        match kind {
            SourceKind::Tencent => self.tencent.request_timeout_ms,
            SourceKind::Eastmoney => self.eastmoney.request_timeout_ms,
            SourceKind::Sina => self.sina.request_timeout_ms,
            SourceKind::Sse => self.sse.request_timeout_ms,
            SourceKind::File | SourceKind::Scripted => None,
        }
    }

    /// Timeout (milliseconds) of one request to a source of `kind`: its own section's, else
    /// `request_timeout_ms`.
    pub fn timeout_of(&self, kind: SourceKind) -> u64 {
        self.own_timeout(kind).unwrap_or(self.request_timeout_ms)
    }

    /// [`Self::timeout_of`] the kind named `name`; a source of another name takes
    /// `request_timeout_ms`.
    pub fn timeout_of_name(&self, name: &str) -> u64 {
        SourceKind::from_name(name).map_or(self.request_timeout_ms, |k| self.timeout_of(k))
    }

    /// Whether a source of `kind` can be built in this build from these settings: a vendor kind
    /// needs [`VENDOR_FEATURE`], an HTTP kind its `base_url`; the error names what to set.
    pub fn require(&self, kind: SourceKind) -> Result<(), String> {
        if kind.is_vendor() && !VENDOR_SOURCES {
            return Err(
                format!(
                    "the {} source is a vendor source, compiled only with the cargo feature {VENDOR_FEATURE}: build kunlun-quote with --features kunlun-quote/{VENDOR_FEATURE}, or choose another source",
                    kind.as_str()
                )
            );
        }
        match self.endpoint(kind) {
            Some((url, _)) if url.trim().is_empty() => Err(format!(
                "[markets.cna.source.{0}] base_url must be set: the {0} source has no default endpoint",
                kind.as_str()
            )),
            _ => Ok(()),
        }
    }

    fn validate(&self) -> Result<(), String> {
        let s = "[markets.cna.source]";
        if self.request_timeout_ms == 0 {
            return Err(format!("{s} request_timeout_ms must be greater than zero"));
        }
        for kind in [
            SourceKind::Tencent,
            SourceKind::Eastmoney,
            SourceKind::Sina,
            SourceKind::Sse,
        ] {
            if self.own_timeout(kind) == Some(0) {
                return Err(format!(
                    "[markets.cna.source.{}] request_timeout_ms must be greater than zero",
                    kind.as_str()
                ));
            }
        }
        if self.fallback.len() > MAX_FALLBACKS {
            return Err(format!(
                "{s} fallback names {} kinds; at most {MAX_FALLBACKS}",
                self.fallback.len()
            ));
        }
        let kinds = self.kinds();
        if let Some(k) = kinds.iter().find(|k| k.is_authority()) {
            return Err(
                format!(
                    "{s} kind and fallback cannot name {}: it serves one exchange (Shanghai) and revises the day's bars after the close; set [markets.cna.revise] instead",
                    k.as_str()
                )
            );
        }
        if let Some((_, twice)) = kinds.iter().enumerate().find(|(i, k)| kinds[..*i].contains(k)) {
            return Err(format!(
                "{s} fallback must name kinds other than kind and each other ({} appears twice)",
                twice.as_str()
            ));
        }
        let longest = kinds
            .iter()
            .map(|k| self.timeout_of(*k))
            .chain([self.request_timeout_ms])
            .max()
            .unwrap_or(self.request_timeout_ms);
        if self.history_timeout_ms < longest {
            return Err(format!(
                "{s} history_timeout_ms must be at least the request timeout of every source ({longest} ms)"
            ));
        }
        for (section, url) in [
            ("[markets.cna.source.tencent]", &self.tencent.base_url),
            ("[markets.cna.source.eastmoney]", &self.eastmoney.base_url),
            ("[markets.cna.source.sina]", &self.sina.base_url),
            ("[markets.cna.source.sse]", &self.sse.base_url),
        ] {
            if !url.is_empty() && !is_http_url(url) {
                return Err(format!("{section} base_url {url:?} must be an http(s) URL"));
            }
        }
        if kinds.iter().any(|k| k.is_http()) && self.user_agent.trim().is_empty() {
            return Err(format!("{s} user_agent must not be empty"));
        }
        if kinds.contains(&SourceKind::File) && self.bars_dir.as_os_str().is_empty() {
            return Err(format!("{s} bars_dir must not be empty for the \"file\" source"));
        }
        for (i, kind) in kinds.iter().enumerate() {
            let role = if i == 0 { "kind" } else { "fallback" };
            self.require(*kind)
                .map_err(|e| format!("{s} {role} {:?}: {e}", kind.as_str()))?;
        }
        Ok(())
    }
}

/// The settings of one circuit breaker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BreakerConfig {
    /// Consecutive anomalies that open the breaker
    pub trip_after: u32,
    /// HTTP statuses that open the breaker at once (suspected blocking)
    pub block_statuses: Vec<u16>,
    /// First pause (seconds) of an open breaker
    pub backoff_initial_s: u32,
    /// Longest pause (seconds); the pause doubles after every failed probe
    pub backoff_max_s: u32,
}

impl Default for BreakerConfig {
    fn default() -> Self {
        Self {
            trip_after: 3,
            block_statuses: vec![403, 429, 456],
            backoff_initial_s: 30,
            backoff_max_s: 600,
        }
    }
}

impl BreakerConfig {
    fn validate(&self, section: &str) -> Result<(), String> {
        if self.trip_after == 0 {
            return Err(format!("{section} trip_after must be at least 1"));
        }
        if self.backoff_initial_s == 0 || self.backoff_initial_s > self.backoff_max_s {
            return Err(format!("{section} need 0 < backoff_initial_s <= backoff_max_s"));
        }
        if let Some(bad) = self
            .block_statuses
            .iter()
            .find(|c| !(100..=599).contains(*c) || **c == 200)
        {
            return Err(format!(
                "{section} block_statuses contains {bad}, which is not an error status"
            ));
        }
        Ok(())
    }
}

/// `[markets.cna.breaker.<kind>]`: the breaker settings of one kind that differ from
/// `[markets.cna.breaker]`; an absent key keeps the shared value.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BreakerOverride {
    /// Consecutive anomalies that open the breaker
    pub trip_after: Option<u32>,
    /// HTTP statuses that open the breaker at once
    pub block_statuses: Option<Vec<u16>>,
    /// First pause (seconds) of an open breaker
    pub backoff_initial_s: Option<u32>,
    /// Longest pause (seconds)
    pub backoff_max_s: Option<u32>,
}

/// `[markets.cna.breaker]`: the settings of the circuit breaker each source has, and
/// `[markets.cna.breaker.tencent|eastmoney|sina]` for the sources of a kind that differ.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SourceBreakers {
    /// Consecutive anomalies that open the breaker
    pub trip_after: u32,
    /// HTTP statuses that open the breaker at once (suspected blocking)
    pub block_statuses: Vec<u16>,
    /// First pause (seconds) of an open breaker
    pub backoff_initial_s: u32,
    /// Longest pause (seconds); the pause doubles after every failed probe
    pub backoff_max_s: u32,
    /// The `tencent` source's settings that differ
    pub tencent: Option<BreakerOverride>,
    /// The `eastmoney` source's settings that differ
    pub eastmoney: Option<BreakerOverride>,
    /// The `sina` source's settings that differ
    pub sina: Option<BreakerOverride>,
}

impl Default for SourceBreakers {
    fn default() -> Self {
        let b = BreakerConfig::default();
        Self {
            trip_after: b.trip_after,
            block_statuses: b.block_statuses,
            backoff_initial_s: b.backoff_initial_s,
            backoff_max_s: b.backoff_max_s,
            tencent: None,
            eastmoney: None,
            sina: None,
        }
    }
}

impl SourceBreakers {
    /// The shared settings.
    pub fn base(&self) -> BreakerConfig {
        BreakerConfig {
            trip_after: self.trip_after,
            block_statuses: self.block_statuses.clone(),
            backoff_initial_s: self.backoff_initial_s,
            backoff_max_s: self.backoff_max_s,
        }
    }

    /// The settings of `kind` that differ, if any.
    pub fn override_of(&self, kind: SourceKind) -> Option<&BreakerOverride> {
        match kind {
            SourceKind::Tencent => self.tencent.as_ref(),
            SourceKind::Eastmoney => self.eastmoney.as_ref(),
            SourceKind::Sina => self.sina.as_ref(),
            SourceKind::File | SourceKind::Scripted | SourceKind::Sse => None,
        }
    }

    /// The settings of a source of `kind`: its section's values over the shared ones.
    pub fn of(&self, kind: SourceKind) -> BreakerConfig {
        let base = self.base();
        let Some(o) = self.override_of(kind) else {
            return base;
        };
        BreakerConfig {
            trip_after: o.trip_after.unwrap_or(base.trip_after),
            block_statuses: o.block_statuses.clone().unwrap_or(base.block_statuses),
            backoff_initial_s: o.backoff_initial_s.unwrap_or(base.backoff_initial_s),
            backoff_max_s: o.backoff_max_s.unwrap_or(base.backoff_max_s),
        }
    }

    /// [`Self::of`] the kind named `name`; a source of another name takes the shared settings.
    pub fn of_name(&self, name: &str) -> BreakerConfig {
        SourceKind::from_name(name).map_or_else(|| self.base(), |k| self.of(k))
    }

    fn validate(&self) -> Result<(), String> {
        self.base().validate("[markets.cna.breaker]")?;
        for kind in [SourceKind::Tencent, SourceKind::Eastmoney, SourceKind::Sina] {
            if self.override_of(kind).is_some() {
                self.of(kind)
                    .validate(&format!("[markets.cna.breaker.{}]", kind.as_str()))?;
            }
        }
        Ok(())
    }
}

/// `[markets.cna.revise]`: the daily revision of the day's bars by an exchange source after the
/// close. The vendor chain serves the session; on every trading day at `at` the day's bars of the
/// symbols the exchange source serves (Shanghai-listed) are fetched from it and revise, relabel
/// or complete the day's bars (see [`crate::markets::cna::revise`]); Shenzhen bars stay as the
/// chain gave them. Off by default; the development template turns it on.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ReviseConfig {
    /// Run the revision
    pub enabled: bool,
    /// The exchange source (`sse`)
    pub source: SourceKind,
    /// Local time (of `[markets.cna] timezone`) of the first attempt on a trading day; not before
    /// `[markets.cna.schedule] close_sweep_deadline`, so the close sweep is over
    #[serde(with = "hhmm")]
    pub at: NaiveTime,
    /// Seconds from the end of an attempt to the next one for the symbols that failed
    pub retry_s: u32,
    /// Local time after which no attempt starts; symbols still failing then are given up for the
    /// day
    #[serde(with = "hhmm")]
    pub give_up_at: NaiveTime,
}

impl Default for ReviseConfig {
    fn default() -> Self {
        let t = |h, m| NaiveTime::from_hms_opt(h, m, 0).unwrap_or(NaiveTime::MIN);
        Self {
            enabled: false,
            source: SourceKind::Sse,
            at: t(15, 20),
            retry_s: 600,
            give_up_at: t(18, 0),
        }
    }
}

impl ReviseConfig {
    fn validate(&self, close_sweep_deadline: NaiveTime) -> Result<(), String> {
        let s = "[markets.cna.revise]";
        if !self.source.is_authority() {
            return Err(format!(
                "{s} source {:?} must be an exchange source (sse)",
                self.source.as_str()
            ));
        }
        if !self.enabled {
            return Ok(());
        }
        if self.retry_s == 0 {
            return Err(format!("{s} retry_s must be at least 1"));
        }
        if self.at < close_sweep_deadline {
            return Err(format!("{s} at {} must not be before [markets.cna.schedule] close_sweep_deadline {close_sweep_deadline} (the close sweep runs first)", self.at));
        }
        if self.give_up_at <= self.at {
            return Err(format!("{s} need at < give_up_at"));
        }
        Ok(())
    }
}

/// Largest `[markets.cna.instruments] keep_days`.
pub const MAX_KEEP_DAYS: u32 = 30;
/// Largest `[markets.cna.instruments] industries_days`.
pub const MAX_INDUSTRIES_DAYS: u32 = 90;

/// A source of the instrument master.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstrumentSourceKind {
    /// Eastmoney's list endpoint, page by page per board: codes, names, base prices, limits,
    /// listing dates, share counts, status (a vendor source, [`VENDOR_FEATURE`])
    Eastmoney,
    /// Sina's node list (`hs_a`): codes, names and base prices; kunlun computes the limits (a
    /// vendor source)
    Sina,
    /// Recorded list answers in `files_dir`, one file per board (development, compose,
    /// end-to-end tests); reaches no network
    #[default]
    File,
    /// No source (a fallback that is turned off)
    None,
}

impl InstrumentSourceKind {
    /// Name in the configuration, the store, the logs and the views.
    pub const fn as_str(self) -> &'static str {
        match self {
            InstrumentSourceKind::Eastmoney => "eastmoney",
            InstrumentSourceKind::Sina => "sina",
            InstrumentSourceKind::File => "file",
            InstrumentSourceKind::None => "none",
        }
    }

    /// Whether the source is a vendor source, compiled only with [`VENDOR_FEATURE`].
    pub const fn is_vendor(self) -> bool {
        matches!(self, InstrumentSourceKind::Eastmoney | InstrumentSourceKind::Sina)
    }
}

/// The source of the day's ex-dividend list.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExdivSourceKind {
    /// Eastmoney's data center (`RPT_SHAREBONUS_DET`), one request a day (a vendor source,
    /// [`VENDOR_FEATURE`])
    Eastmoney,
    /// `{files_dir}/exdiv_{YYYYMMDD}.json` in the data center's format (absent: none that day)
    #[default]
    File,
    /// None: computed limits are not corrected on ex-dates
    None,
}

impl ExdivSourceKind {
    /// Name in the configuration and the logs.
    pub const fn as_str(self) -> &'static str {
        match self {
            ExdivSourceKind::Eastmoney => "eastmoney",
            ExdivSourceKind::File => "file",
            ExdivSourceKind::None => "none",
        }
    }

    /// Whether the source is a vendor source, compiled only with [`VENDOR_FEATURE`].
    pub const fn is_vendor(self) -> bool {
        matches!(self, ExdivSourceKind::Eastmoney)
    }
}

/// The source of the industries of the shares.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IndustrySourceKind {
    /// Sina's tree of the Shenwan classification and the node list of each industry (a vendor
    /// source, [`VENDOR_FEATURE`])
    Sina,
    /// `{files_dir}/industries.json`
    File,
    /// None: an industry comes from the list of the master alone, when that has one
    #[default]
    None,
}

impl IndustrySourceKind {
    /// Name in the configuration and the logs.
    pub const fn as_str(self) -> &'static str {
        match self {
            IndustrySourceKind::Sina => "sina",
            IndustrySourceKind::File => "file",
            IndustrySourceKind::None => "none",
        }
    }

    /// Whether the source is a vendor source, compiled only with [`VENDOR_FEATURE`].
    pub const fn is_vendor(self) -> bool {
        matches!(self, IndustrySourceKind::Sina)
    }
}

/// `[markets.cna.instruments.eastmoney]`
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct InstrumentsEastmoney {
    /// List endpoint; no default, required while `source` or `fallback` is `eastmoney`
    pub clist_url: String,
    /// Ex-dividend list endpoint; no default, required while `exdiv` is `eastmoney`
    pub exdiv_url: String,
    /// `Referer` of the list requests; empty (the default) sends none
    pub referer: String,
    /// `Referer` of the ex-dividend requests; empty (the default) sends none
    pub exdiv_referer: String,
}

/// `[markets.cna.instruments.sina]`
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct InstrumentsSina {
    /// Node list endpoint; no default, required while `source`, `fallback` or `industries` is `sina`
    pub node_url: String,
    /// Endpoint of the tree of the nodes; no default, required while `industries` is `sina`
    pub tree_url: String,
    /// `Referer`; empty (the default) sends none
    pub referer: String,
}

/// `[markets.cna.instruments.breaker]`: the circuit breaker of the primary source of the
/// instrument master, apart from the breakers of the bar sources.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct InstrumentsBreaker {
    /// Consecutive failed pages that open the breaker (the attempt then goes to the fallback)
    pub trip_after: u32,
    /// HTTP statuses that open the breaker at once
    pub block_statuses: Vec<u16>,
    /// First and longest pause (milliseconds) of an open breaker; the pause doubles after every
    /// failed probe
    pub backoff_ms: Vec<u64>,
}

impl Default for InstrumentsBreaker {
    fn default() -> Self {
        Self {
            trip_after: 3,
            block_statuses: vec![403, 429, 456],
            backoff_ms: vec![30_000, 600_000],
        }
    }
}

impl InstrumentsBreaker {
    /// The settings of a bar-source breaker with these values (pauses in whole seconds, at
    /// least one).
    pub fn breaker_config(&self) -> BreakerConfig {
        let s = |ms: u64| u32::try_from(ms.div_ceil(1_000).max(1)).unwrap_or(u32::MAX);
        let first = self.backoff_ms.first().copied().unwrap_or(30_000);
        let last = self.backoff_ms.get(1).copied().unwrap_or(first);
        BreakerConfig {
            trip_after: self.trip_after,
            block_statuses: self.block_statuses.clone(),
            backoff_initial_s: s(first),
            backoff_max_s: s(last),
        }
    }
}

/// `[markets.cna.instruments]`: the daily A-share instrument master (商品档) this service
/// fetches, stores and announces. Off by default.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct InstrumentsConfig {
    /// Fetch the master
    pub enabled: bool,
    /// Local time (of `[markets.cna] timezone`) of the pre-open version on trading days
    #[serde(with = "hhmm")]
    pub fetch_at: NaiveTime,
    /// Local time of the confirmation with the source's values; `""` turns it off
    #[serde(with = "opt_hhmm")]
    pub confirm_at: Option<NaiveTime>,
    /// Local time after which a day's fetch is not retried (the day is `failed` without a version)
    #[serde(with = "hhmm")]
    pub deadline: NaiveTime,
    /// Minutes before the retries of a failed attempt; the last value repeats
    pub retry_minutes: Vec<u32>,
    /// Boards collected
    pub boards: Vec<Board>,
    /// Primary source
    pub source: InstrumentSourceKind,
    /// Source of a pre-open attempt the primary fails; `none` turns it off
    pub fallback: InstrumentSourceKind,
    /// Source of the day's ex-dividend list
    pub exdiv: ExdivSourceKind,
    /// Least time (milliseconds) between two requests of an attempt
    pub min_interval_ms: u64,
    /// Each wait moves by up to this percentage
    pub jitter_pct: u8,
    /// Timeout (milliseconds) of one request
    pub request_timeout_ms: u64,
    /// Ready trading days kept
    pub keep_days: u32,
    /// A version with fewer rows is not published
    pub min_rows: u32,
    /// A row count further than this percentage from the previous ready day's is logged
    pub max_change_pct: u32,
    /// Values of Eastmoney's trading status (`f292`) of a suspended share
    pub suspended_codes: Vec<i64>,
    /// Share (%) of the normal rows without a last price (`-`, or 0 on Sina) from which a
    /// pre-open list counts as the source's list of the new day (its base prices and limits are
    /// then taken); 0 never takes them before the opening auction
    pub rolled_cleared_pct: u8,
    /// Directory of the `file` sources (relative to this file)
    pub files_dir: PathBuf,
    /// Source of the industries of the shares
    pub industries: IndustrySourceKind,
    /// Local time the industries are read at, on the first trading day after the start and then
    /// every `industries_days` days; after `deadline`
    #[serde(with = "hhmm")]
    pub industries_at: NaiveTime,
    /// Days until the industries are read again
    pub industries_days: u32,
    /// Eastmoney endpoints
    pub eastmoney: InstrumentsEastmoney,
    /// Sina endpoint
    pub sina: InstrumentsSina,
    /// Price limit rules
    pub limits: LimitCfg,
    /// Breaker of the primary source
    pub breaker: InstrumentsBreaker,
}

impl Default for InstrumentsConfig {
    fn default() -> Self {
        let t = |h, m| NaiveTime::from_hms_opt(h, m, 0).unwrap_or(NaiveTime::MIN);
        Self {
            enabled: false,
            fetch_at: t(8, 0),
            confirm_at: Some(t(9, 20)),
            deadline: t(15, 0),
            retry_minutes: vec![1, 2, 4, 8, 15],
            boards: Board::DEFAULT.to_vec(),
            source: InstrumentSourceKind::File,
            fallback: InstrumentSourceKind::None,
            exdiv: ExdivSourceKind::File,
            min_interval_ms: 1_000,
            jitter_pct: 20,
            request_timeout_ms: 5_000,
            keep_days: 3,
            min_rows: 4_000,
            max_change_pct: 5,
            suspended_codes: Vec::new(),
            rolled_cleared_pct: 90,
            files_dir: PathBuf::from("instruments_fixture"),
            industries: IndustrySourceKind::None,
            industries_at: t(16, 30),
            industries_days: 7,
            eastmoney: InstrumentsEastmoney::default(),
            sina: InstrumentsSina::default(),
            limits: LimitCfg::default(),
            breaker: InstrumentsBreaker::default(),
        }
    }
}

impl InstrumentsConfig {
    /// Minutes before retry `n` (1 for the first failure).
    pub fn retry_after_min(&self, n: u32) -> u32 {
        let i = usize::try_from(n.max(1) - 1).unwrap_or(usize::MAX);
        self.retry_minutes
            .get(i)
            .or(self.retry_minutes.last())
            .copied()
            .unwrap_or(15)
    }

    /// Whether a source of the master reads `files_dir`.
    pub fn uses_files(&self) -> bool {
        self.source == InstrumentSourceKind::File
            || self.fallback == InstrumentSourceKind::File
            || self.exdiv == ExdivSourceKind::File
            || self.industries == IndustrySourceKind::File
    }

    /// Whether the sources of `source`, `fallback`, `exdiv` and `industries` can be built in this build from
    /// these settings: a vendor source needs [`VENDOR_FEATURE`] and its endpoint; the error names
    /// what to set.
    pub fn require_sources(&self) -> Result<(), String> {
        let s = "[markets.cna.instruments]";
        let vendor = |key: &str, name: &str| {
            format!(
                "{s} {key} {name:?} is a vendor source, compiled only with the cargo feature {VENDOR_FEATURE}: build kunlun-quote with --features kunlun-quote/{VENDOR_FEATURE}, or choose \"file\""
            )
        };
        for (key, kind) in [("source", self.source), ("fallback", self.fallback)] {
            if kind.is_vendor() && !VENDOR_SOURCES {
                return Err(vendor(key, kind.as_str()));
            }
            let (section, url_key, url) = match kind {
                InstrumentSourceKind::Eastmoney => ("eastmoney", "clist_url", &self.eastmoney.clist_url),
                InstrumentSourceKind::Sina => ("sina", "node_url", &self.sina.node_url),
                InstrumentSourceKind::File | InstrumentSourceKind::None => {
                    continue;
                }
            };
            if url.trim().is_empty() {
                return Err(format!("{s} {key} {:?} needs [markets.cna.instruments.{section}] {url_key}: the source has no default endpoint", kind.as_str()));
            }
        }
        if self.exdiv.is_vendor() {
            if !VENDOR_SOURCES {
                return Err(vendor("exdiv", self.exdiv.as_str()));
            }
            if self.eastmoney.exdiv_url.trim().is_empty() {
                return Err(format!("{s} exdiv \"eastmoney\" needs [markets.cna.instruments.eastmoney] exdiv_url: the source has no default endpoint"));
            }
        }
        if self.industries.is_vendor() {
            if !VENDOR_SOURCES {
                return Err(vendor("industries", self.industries.as_str()));
            }
            for (key, url) in [("node_url", &self.sina.node_url), ("tree_url", &self.sina.tree_url)] {
                if url.trim().is_empty() {
                    return Err(format!("{s} industries \"sina\" needs [markets.cna.instruments.sina] {key}: the source has no default endpoint"));
                }
            }
        }
        Ok(())
    }

    fn validate(&self) -> Result<(), String> {
        let s = "[markets.cna.instruments]";
        if let Some(c) = self.confirm_at {
            if !(self.fetch_at < c && c < self.deadline) {
                return Err(format!("{s} need fetch_at < confirm_at < deadline"));
            }
        } else if self.fetch_at >= self.deadline {
            return Err(format!("{s} need fetch_at < deadline"));
        }
        if self.retry_minutes.is_empty() || self.retry_minutes.contains(&0) {
            return Err(format!("{s} retry_minutes must hold at least one value above zero"));
        }
        if self.boards.is_empty() {
            return Err(format!("{s} boards must name at least one board"));
        }
        if let Some((i, b)) = self
            .boards
            .iter()
            .enumerate()
            .find(|(i, b)| self.boards[..*i].contains(b))
        {
            return Err(format!("{s} boards repeat {b} (entry {})", i + 1));
        }
        if self.source == InstrumentSourceKind::None {
            return Err(format!("{s} source must be file, eastmoney or sina"));
        }
        if self.fallback != InstrumentSourceKind::None && self.fallback == self.source {
            return Err(format!(
                "{s} fallback must be another source than source ({})",
                self.source.as_str()
            ));
        }
        if self.min_interval_ms == 0 || self.request_timeout_ms == 0 {
            return Err(format!(
                "{s} min_interval_ms and request_timeout_ms must be greater than zero"
            ));
        }
        if self.jitter_pct > 50 {
            return Err(format!("{s} jitter_pct must be at most 50"));
        }
        if !(1..=MAX_KEEP_DAYS).contains(&self.keep_days) {
            return Err(format!("{s} keep_days must be 1 to {MAX_KEEP_DAYS}"));
        }
        if self.max_change_pct > 100 || self.rolled_cleared_pct > 100 {
            return Err(format!(
                "{s} max_change_pct and rolled_cleared_pct are percentages (at most 100)"
            ));
        }
        if self.industries != IndustrySourceKind::None && self.industries_at < self.deadline {
            return Err(format!("{s} industries_at must not be before deadline"));
        }
        if !(1..=MAX_INDUSTRIES_DAYS).contains(&self.industries_days) {
            return Err(format!("{s} industries_days must be 1 to {MAX_INDUSTRIES_DAYS}"));
        }
        if self.uses_files() && self.files_dir.as_os_str().is_empty() {
            return Err(format!("{s} files_dir must not be empty for a \"file\" source"));
        }
        for (key, url) in [
            (
                "[markets.cna.instruments.eastmoney] clist_url",
                &self.eastmoney.clist_url,
            ),
            (
                "[markets.cna.instruments.eastmoney] exdiv_url",
                &self.eastmoney.exdiv_url,
            ),
            ("[markets.cna.instruments.sina] node_url", &self.sina.node_url),
            ("[markets.cna.instruments.sina] tree_url", &self.sina.tree_url),
        ] {
            if !url.is_empty() && !is_http_url(url) {
                return Err(format!("{key} {url:?} must be an http(s) URL"));
            }
        }
        if self.enabled {
            self.require_sources()?;
        }
        self.limits
            .validate()
            .map_err(|e| format!("[markets.cna.instruments.limits] {e}"))?;
        let b = &self.breaker;
        if b.trip_after == 0 {
            return Err("[markets.cna.instruments.breaker] trip_after must be at least 1".into());
        }
        if b.backoff_ms.len() != 2 || b.backoff_ms[0] == 0 || b.backoff_ms[0] > b.backoff_ms[1] {
            return Err(
                "[markets.cna.instruments.breaker] backoff_ms must be [first, longest] with 0 < first <= longest"
                    .into(),
            );
        }
        if let Some(bad) = b
            .block_statuses
            .iter()
            .find(|c| !(100..=599).contains(*c) || **c == 200)
        {
            return Err(format!(
                "[markets.cna.instruments.breaker] block_statuses contains {bad}, which is not an error status"
            ));
        }
        Ok(())
    }
}

/// `HH:MM` or `""` (none).
mod opt_hhmm {
    use chrono::NaiveTime;
    use serde::{Deserialize, Deserializer};

    /// Deserializes `HH:MM`, `HH:MM:SS` or an empty string (none).
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<NaiveTime>, D::Error> {
        let s = String::deserialize(d)?;
        if s.trim().is_empty() {
            return Ok(None);
        }
        kunlun_common::market::params::hhmm::parse(&s)
            .map(Some)
            .map_err(serde::de::Error::custom)
    }
}

/// `[markets.fx]`
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FxConfig {
    /// Must stay false: the FX module has only its interface
    pub enabled: bool,
}

/// `[calendar]`: the A-share trading calendar this service keeps in its store, crawls from the
/// exchanges and serves to its subscribers. Off by default; the configuration templates turn it on.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CalendarConfig {
    /// Keep the calendar; `false` takes the holidays from `[markets.cna] holidays_file` alone
    pub enabled: bool,
    /// Fetch the exchange sites; `false` imports the holiday file and serves the calendar only
    pub crawl: bool,
    /// SSE holiday list page; no default, required while `enabled` and `crawl` are both true
    pub sse_list_url: String,
    /// SSE site the list's relative links resolve against; no default, required like
    /// `sse_list_url`
    pub sse_base_url: String,
    /// SZSE month calendar endpoint; `{month}` stands for `YYYY-MM`; no default, required like
    /// `sse_list_url`
    pub szse_month_url: String,
    /// `User-Agent` header of the calendar requests (default [`CALENDAR_USER_AGENT`])
    pub user_agent: String,
    /// Timeout (milliseconds) of one request
    pub request_timeout_ms: u64,
    /// Least time (milliseconds) between two requests to one host
    pub min_interval_ms: u64,
    /// Further list pages read when the first one lacks a year
    pub max_list_pages: u32,
    /// Day of the month of the monthly run
    pub run_day: u32,
    /// Local time (of `[markets.cna] timezone`) of the scheduled runs
    #[serde(with = "hhmm")]
    pub run_at: NaiveTime,
    /// Day of December from which the run is daily until next year has an applied version
    pub december_daily_from: u32,
    /// Seconds after the start at which a due startup run begins
    pub startup_delay_s: u64,
    /// When a new year is applied without an administrator
    pub auto_apply: AutoApply,
    /// 1 January of this year and next year, when it is a weekday and the year has no applied
    /// version, is a provisional holiday
    pub provisional_new_year: bool,
}

impl Default for CalendarConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            crawl: true,
            sse_list_url: String::new(),
            sse_base_url: String::new(),
            szse_month_url: String::new(),
            user_agent: CALENDAR_USER_AGENT.into(),
            request_timeout_ms: 10_000,
            min_interval_ms: 2_000,
            max_list_pages: 2,
            run_day: 1,
            run_at: NaiveTime::from_hms_opt(20, 30, 0).unwrap_or(NaiveTime::MIN),
            december_daily_from: 10,
            startup_delay_s: 300,
            auto_apply: AutoApply::NewYearCrossChecked,
            provisional_new_year: true,
        }
    }
}

impl CalendarConfig {
    /// Whether the crawler runs: the calendar is kept and crawls the exchange sites.
    pub fn crawls(&self) -> bool {
        self.enabled && self.crawl
    }

    fn validate(&self) -> Result<(), String> {
        let s = "[calendar]";
        for (key, url) in [
            ("sse_list_url", &self.sse_list_url),
            ("sse_base_url", &self.sse_base_url),
            ("szse_month_url", &self.szse_month_url),
        ] {
            if url.trim().is_empty() {
                if self.crawls() {
                    return Err(format!("{s} {key} must be set while enabled and crawl are true: the crawler has no default endpoint (crawl = false imports the holiday file instead)"));
                }
                continue;
            }
            if !is_http_url(url) {
                return Err(format!("{s} {key} {url:?} must be an http(s) URL"));
            }
        }
        if !self.szse_month_url.is_empty() && !self.szse_month_url.contains(SZSE_MONTH_PLACEHOLDER) {
            return Err(format!(
                "{s} szse_month_url must contain {SZSE_MONTH_PLACEHOLDER} (the month asked for)"
            ));
        }
        if self.crawl && self.user_agent.trim().is_empty() {
            return Err(format!("{s} user_agent must not be empty"));
        }
        if self.request_timeout_ms == 0 {
            return Err(format!("{s} request_timeout_ms must be greater than zero"));
        }
        if self.max_list_pages > MAX_LIST_PAGES {
            return Err(format!("{s} max_list_pages must be at most {MAX_LIST_PAGES}"));
        }
        if !(1..=MAX_RUN_DAY).contains(&self.run_day) {
            return Err(format!("{s} run_day must be 1 to {MAX_RUN_DAY}"));
        }
        if !(1..=31).contains(&self.december_daily_from) {
            return Err(format!("{s} december_daily_from must be 1 to 31"));
        }
        Ok(())
    }
}

/// `[admin_query]`: the read-only admin queries (`0x1A`, K31) kunlun-system sends for the
/// manager-app. Off by default; the configuration templates turn it on.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AdminQueryConfig {
    /// Answer admin queries; `false` answers each one with the error `disabled`
    pub enabled: bool,
    /// `client` names of the queries allowed; others get the error `not_allowed`
    pub clients: Vec<String>,
}

impl Default for AdminQueryConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            clients: vec!["system".into()],
        }
    }
}

impl AdminQueryConfig {
    /// Whether `client` may query.
    pub fn allows(&self, client: &str) -> bool {
        self.clients.iter().any(|c| c == client)
    }

    fn validate(&self) -> Result<(), String> {
        let s = "[admin_query]";
        if let Some(bad) = self.clients.iter().find(|c| !valid_name(c, MAX_CLIENT_CHARS)) {
            return Err(format!(
                "{s} client {bad:?} must be 1 to {MAX_CLIENT_CHARS} letters, digits, '-' or '_'"
            ));
        }
        if self.enabled && self.clients.is_empty() {
            return Err(format!("{s} clients must not be empty while enabled"));
        }
        Ok(())
    }
}

/// A subscriber or client name: 1 to `max` letters, digits, `-` or `_`.
fn valid_name(name: &str, max: usize) -> bool {
    !name.is_empty()
        && name.chars().count() <= max
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Whether `url` starts with `http://` or `https://`.
fn is_http_url(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://")
}

impl QuoteConfig {
    /// Validate configuration values and return the first error.
    pub fn validate(&self) -> Result<(), String> {
        if self.quote.data_dir.as_os_str().is_empty() {
            return Err("[quote] data_dir must not be empty".into());
        }
        if self.listener.bind.trim().is_empty() || self.admin.bind.trim().is_empty() {
            return Err("[listener] bind and [admin] bind must not be empty".into());
        }
        if self.listener.queue_capacity == 0 {
            return Err("[listener] queue_capacity must be greater than zero".into());
        }
        if self.registry.subscribers.is_empty() {
            return Err("[registry.subscribers] needs at least one subscriber".into());
        }
        for (name, sub) in &self.registry.subscribers {
            if !valid_name(name, MAX_SUBSCRIBER_CHARS) {
                return Err(format!("[registry.subscribers] name {name:?} must be 1 to {MAX_SUBSCRIBER_CHARS} letters, digits, '-' or '_'"));
            }
            if sub.max_symbols == 0 {
                return Err(format!("[registry.subscribers.{name}] max_symbols must be at least 1"));
            }
            if sub.tier == 0 || sub.tier > MAX_SUBSCRIBER_TIER {
                return Err(format!("[registry.subscribers.{name}] tier must be 1 to {MAX_SUBSCRIBER_TIER} (the watchlist's symbols are tier 4, lingering ones 5)"));
            }
        }
        if self.registry.bulk_remove_warn == 0 || self.registry.orphan_alert_after_days == 0 {
            return Err("[registry] bulk_remove_warn and orphan_alert_after_days must be at least 1".into());
        }
        if self.hub.session_queue_batches == 0 || self.hub.max_catch_up_bars == 0 {
            return Err("[hub] session_queue_batches and max_catch_up_bars must be greater than zero".into());
        }
        self.database.validate()?;
        if self.retention.fetch_log_days == 0 {
            return Err("[retention] fetch_log_days must be at least 1".into());
        }
        if self.retention.fetch_log_days > MAX_RETENTION_DAYS || self.retention.cna_bar_days > MAX_RETENTION_DAYS {
            return Err(format!("[retention] days must not exceed {MAX_RETENTION_DAYS}"));
        }
        if self.markets.fx.enabled {
            return Err("[markets.fx] enabled = true is not supported: the FX module has no data source".into());
        }
        if !self.markets.cna.enabled {
            return Err("[markets.cna] enabled = false leaves the service without any market".into());
        }
        self.markets.cna.validate()?;
        self.calendar.validate()?;
        self.admin_query.validate()
    }

    /// Directory of the trading calendar's snapshot files (`{[quote] data_dir}/calendar`).
    pub fn calendar_dir(&self) -> PathBuf {
        self.quote.data_dir.join("calendar")
    }

    /// Resolve a relative path against the directory of the configuration file.
    pub fn resolve(&self, p: &Path) -> PathBuf {
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            self.base_dir.join(p)
        }
    }

    /// Instrument file; `None` when not configured.
    pub fn instruments_path(&self) -> Option<PathBuf> {
        (!self.quote.instruments.as_os_str().is_empty()).then(|| self.resolve(&self.quote.instruments))
    }

    /// A-share holiday file; `None` when not configured.
    pub fn holidays_path(&self) -> Option<PathBuf> {
        (!self.markets.cna.holidays_file.as_os_str().is_empty()).then(|| self.resolve(&self.markets.cna.holidays_file))
    }

    /// Directory of the `file` source.
    pub fn bars_dir(&self) -> PathBuf {
        self.resolve(&self.markets.cna.source.bars_dir)
    }

    /// Directory of the instrument master's `file` sources.
    pub fn instruments_dir(&self) -> PathBuf {
        self.resolve(&self.markets.cna.instruments.files_dir)
    }

    /// Whether `name` is on the subscriber allowlist.
    pub fn subscriber(&self, name: &str) -> Option<&SubscriberConfig> {
        self.registry.subscribers.get(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The configuration of the module documentation, with the environment references resolved.
    const SAMPLE: &str = r#"
[quote]
data_dir = "data/quote"
instruments = "../instruments.toml"

[listener]
bind = "0.0.0.0:9130"
allowed_peers = ["127.0.0.1", "127.0.0.1", "127.0.0.1"]
queue_capacity = 4096

[admin]
bind = "127.0.0.1:9131"

[registry]
linger_ms = 0
bulk_remove_warn = 20
orphan_alert_after_days = 7
orphan_auto_remove_after_days = 0

[registry.subscribers.order-cna]
max_symbols = 500
tier = 1
[registry.subscribers.position]
max_symbols = 500
tier = 2
[registry.subscribers.gateway]
max_symbols = 300
tier = 3
[registry.subscribers.account]
max_symbols = 1

[hub]
session_queue_batches = 256
max_catch_up_bars = 2000

[database]
backend = "sqlite"
host = "127.0.0.1"
port = 3306
name = "kunlun_quote"
user = "kunlun_quote"
password = "secret"
ssl_mode = "required"
sqlite_path = "./data/quote/quote.sqlite3"
max_connections = 4
acquire_timeout_ms = 3000
health_check_interval_ms = 5000
run_migrations = true
migrations_table = "_quote_migrations"

[database.buffer]
enabled = true
path = "./data/quote/quote-buffer.sqlite3"
buffer_after_ms = 10000
probe_interval_ms = 5000
max_mb = 512
alert_after_ms = 1800000

[retention]
cna_bar_days = 0
fetch_log_days = 14

[markets.cna]
enabled = true
timezone = "Asia/Shanghai"
day_cutoff = "00:00"
trading_weekdays = [1, 2, 3, 4, 5]
sessions = [
  { start = "09:15", end = "09:25", kind = "opening_auction" },
  { start = "09:30", end = "11:30", kind = "continuous" },
  { start = "13:00", end = "14:57", kind = "continuous" },
  { start = "14:57", end = "15:00", kind = "closing_auction" },
]
holidays_file = "cna_holidays.txt"
watchlist = []

[markets.cna.schedule]
cycle_s = 300
bar_period_s = 300
settle_s = 30
min_interval_ms = 1000
jitter_pct = 20
reserve_pct = 10
overflow = "stretch"
max_symbols = 0
initial_bars = 48
max_datalen = 240
history_bars = 800
sweep_delay_s = 30
close_sweep_deadline = "15:20"
holiday_probe_after = "09:45"
holiday_probe_n = 3
final_settle_s = 30
lag_tolerance_bars = 3

[markets.cna.source]
kind = "file"
fallback = []
request_timeout_ms = 5000
history_timeout_ms = 60000
user_agent = "kunlun-quote/<version> (+https://github.com/fatfingererr/kunlun)"
bars_dir = "bars_fixture"
follow_clock = true

[markets.cna.source.tencent]
base_url = "https://example.invalid/kline"
referer = ""

[markets.cna.source.eastmoney]
base_url = "https://example.invalid/kline"
referer = ""
request_timeout_ms = 2000

[markets.cna.source.sina]
referer = ""

[markets.cna.source.sse]
base_url = "https://example.invalid/mink"
request_timeout_ms = 5000

[markets.cna.breaker]
trip_after = 3
block_statuses = [403, 429, 456]
backoff_initial_s = 30
backoff_max_s = 600

[markets.cna.breaker.eastmoney]
backoff_initial_s = 300
backoff_max_s = 3600

[markets.cna.revise]
enabled = false
source = "sse"
at = "15:20"
retry_s = 600
give_up_at = "18:00"

[markets.cna.instruments]
enabled = false
fetch_at = "08:00"
confirm_at = "09:20"
deadline = "15:00"
retry_minutes = [1, 2, 4, 8, 15]
boards = ["sse_main", "star", "szse_main", "chinext"]
source = "file"
fallback = "none"
exdiv = "file"
min_interval_ms = 1000
jitter_pct = 20
request_timeout_ms = 5000
keep_days = 3
min_rows = 4000
max_change_pct = 5
suspended_codes = []
rolled_cleared_pct = 90
files_dir = "instruments_fixture"
industries = "none"
industries_at = "16:30"
industries_days = 7

[markets.cna.instruments.eastmoney]
clist_url = "https://example.invalid/clist"
exdiv_url = "https://example.invalid/exdiv"
referer = ""
exdiv_referer = ""

[markets.cna.instruments.sina]
node_url = "https://example.invalid/node"
tree_url = "https://example.invalid/tree"
referer = ""

[markets.cna.instruments.limits]
sse_main = 10
szse_main = 10
main_risk_warning = 10
star = 20
chinext = 20
bse = 30
ipo_free_days_main = 5
ipo_free_days_star = 5
ipo_free_days_chinext = 5
ipo_free_days_bse = 1

[markets.cna.instruments.breaker]
trip_after = 3
block_statuses = [403, 429, 456]
backoff_ms = [30000, 600000]

[calendar]
enabled = false
crawl = true
sse_list_url = "https://example.invalid/list/"
sse_base_url = "https://example.invalid"
szse_month_url = "https://example.invalid/month?month={month}"
user_agent = "kunlun-quote/<version> (trading-calendar; +https://github.com/fatfingererr/kunlun)"
request_timeout_ms = 10000
min_interval_ms = 2000
max_list_pages = 2
run_day = 1
run_at = "20:30"
december_daily_from = 10
startup_delay_s = 300
auto_apply = "new_year_cross_checked"
provisional_new_year = true

[admin_query]
enabled = false
clients = ["system"]

[markets.fx]
enabled = false

[redundant_channel.overrides.quote_intake]
ack_model = "cumulative"
ack_batch_size = 16
ack_batch_interval_ms = 5
"#;

    /// [`SAMPLE`] with `<version>` replaced by this crate's version.
    fn sample() -> String {
        SAMPLE.replace("<version>", env!("CARGO_PKG_VERSION"))
    }

    #[test]
    fn sample_parses_and_matches_the_defaults() {
        let cfg: QuoteConfig = toml::from_str(&sample()).unwrap();
        cfg.validate().unwrap();
        assert_eq!(cfg.listener.bind, "0.0.0.0:9130");
        assert_eq!(
            cfg.registry.subscribers.keys().collect::<Vec<_>>(),
            ["account", "gateway", "order-cna", "position"]
        );
        assert_eq!(
            cfg.subscriber("account"),
            Some(&SubscriberConfig {
                max_symbols: 1,
                tier: DEFAULT_SUBSCRIBER_TIER
            }),
            "K30 holds no symbol; at least 1 is required"
        );
        assert_eq!(
            cfg.registry.subscribers,
            RegistryConfig::default().subscribers,
            "the documented allowlist is the default one"
        );
        assert_eq!(
            cfg.subscriber("gateway"),
            Some(&SubscriberConfig {
                max_symbols: 300,
                tier: 3
            })
        );
        let tiers: Vec<(&str, u8)> = cfg
            .registry
            .subscribers
            .iter()
            .map(|(n, s)| (n.as_str(), s.tier))
            .collect();
        assert_eq!(
            tiers,
            [("account", 3), ("gateway", 3), ("order-cna", 1), ("position", 2)]
        );
        // A subscriber without a tier takes the default one.
        let plain: QuoteConfig = toml::from_str("[registry.subscribers.order-cna]\nmax_symbols = 5\n").unwrap();
        plain.validate().unwrap();
        assert_eq!(
            plain.subscriber("order-cna"),
            Some(&SubscriberConfig {
                max_symbols: 5,
                tier: DEFAULT_SUBSCRIBER_TIER
            })
        );
        assert_eq!(cfg.subscriber("ordre"), None);
        assert_eq!(cfg.database.backend, DbBackend::Sqlite);
        assert_eq!(format!("{:?}", cfg.database.password), "\"***\"");
        assert_eq!(cfg.database.password.expose(), "secret");
        assert!(!cfg.database.buffered(), "the buffer only backs MySQL");
        let conn = cfg.database.connection();
        assert_eq!(
            (
                conn.name.as_str(),
                conn.user.as_str(),
                conn.connect_retry_initial_ms,
                conn.connect_retry_max_ms
            ),
            ("kunlun_quote", "kunlun_quote", 5_000, 5_000)
        );
        assert_eq!(
            cfg.database.buffer_connection().sqlite_path,
            PathBuf::from("./data/quote/quote-buffer.sqlite3")
        );
        assert_eq!(cfg.database.buffer_connection().backend, DbBackend::Sqlite);
        let s = &cfg.markets.cna.schedule;
        let d = ScheduleConfig::default();
        assert_eq!(
            (
                s.cycle_s,
                s.settle_s,
                s.min_interval_ms,
                s.jitter_pct,
                s.reserve_pct,
                s.overflow,
                s.close_sweep_deadline,
                s.holiday_probe_after
            ),
            (
                d.cycle_s,
                d.settle_s,
                d.min_interval_ms,
                d.jitter_pct,
                d.reserve_pct,
                d.overflow,
                d.close_sweep_deadline,
                d.holiday_probe_after
            )
        );
        assert_eq!(
            (s.history_bars, d.history_bars, s.max_datalen),
            (DEFAULT_HISTORY_BARS, DEFAULT_HISTORY_BARS, 240),
            "history_bars is not bounded by max_datalen"
        );
        let src = &cfg.markets.cna.source;
        assert_eq!(src.history_timeout_ms, SourceConfig::default().history_timeout_ms);
        assert_eq!((src.kind, src.fallback.as_slice()), (SourceKind::File, [].as_slice()));
        assert_eq!(src.kinds(), vec![SourceKind::File], "the chain in rank order");
        assert_eq!(src.user_agent, DEFAULT_USER_AGENT);
        assert_eq!(
            DEFAULT_USER_AGENT,
            format!(
                "kunlun-quote/{} (+https://github.com/fatfingererr/kunlun)",
                env!("CARGO_PKG_VERSION")
            ),
            "the service, its version and the project"
        );
        assert_eq!(
            src.endpoint(SourceKind::Tencent),
            Some(("https://example.invalid/kline", ""))
        );
        assert_eq!(
            src.endpoint(SourceKind::Eastmoney),
            Some(("https://example.invalid/kline", ""))
        );
        assert_eq!(
            src.endpoint(SourceKind::Sina),
            Some(("", "")),
            "a partial section keeps the kind's defaults: no endpoint, no referer"
        );
        assert_eq!(src.endpoint(SourceKind::File), None);
        assert_eq!(
            src.endpoint(SourceKind::Sse),
            Some(("https://example.invalid/mink", "")),
            "the exchange's endpoint, without a referer"
        );
        assert_eq!(
            src.sse,
            SseEndpoint {
                base_url: "https://example.invalid/mink".into(),
                request_timeout_ms: Some(5_000)
            }
        );
        // The after-close revision: the documented section is the defaults.
        assert_eq!(cfg.markets.cna.revise, ReviseConfig::default());
        let rv = &cfg.markets.cna.revise;
        assert_eq!(
            (rv.enabled, rv.source, rv.at, rv.retry_s, rv.give_up_at),
            (
                false,
                SourceKind::Sse,
                NaiveTime::from_hms_opt(15, 20, 0).unwrap(),
                600,
                NaiveTime::from_hms_opt(18, 0, 0).unwrap()
            )
        );
        // Request timeouts: a source's own, else the shared one.
        let timeouts: Vec<u64> = [SourceKind::Tencent, SourceKind::Eastmoney, SourceKind::Sina]
            .into_iter()
            .map(|k| src.timeout_of(k))
            .collect();
        assert_eq!(timeouts, [5_000, 2_000, 5_000]);
        assert_eq!(
            (
                src.timeout_of_name("eastmoney"),
                src.timeout_of_name("main"),
                src.timeout_of(SourceKind::File)
            ),
            (2_000, 5_000, 5_000)
        );
        // Breakers: Eastmoney's section over the shared settings, the others shared.
        let b = &cfg.markets.cna.breaker;
        assert_eq!(
            b.base(),
            BreakerConfig::default(),
            "the documented [markets.cna.breaker] is the defaults"
        );
        assert_eq!(
            b.of(SourceKind::Eastmoney),
            BreakerConfig {
                backoff_initial_s: 300,
                backoff_max_s: 3_600,
                ..BreakerConfig::default()
            }
        );
        assert_eq!(
            (b.of(SourceKind::Tencent), b.of(SourceKind::Sina), b.of_name("backup")),
            (b.base(), b.base(), b.base())
        );
        assert_eq!(b.of_name("eastmoney").backoff_initial_s, 300);
        assert_eq!(cfg.markets.cna.market_params(), MarketParams::cna_default());
        let no_sites = CalendarConfig {
            sse_list_url: String::new(),
            sse_base_url: String::new(),
            szse_month_url: String::new(),
            ..cfg.calendar.clone()
        };
        assert_eq!(
            no_sites,
            CalendarConfig::default(),
            "the documented [calendar] is the defaults, with example sites"
        );
        assert_eq!(cfg.calendar.user_agent, CALENDAR_USER_AGENT);
        assert!(
            CALENDAR_USER_AGENT.starts_with(&format!(
                "kunlun-quote/{} (trading-calendar;",
                env!("CARGO_PKG_VERSION")
            )),
            "{CALENDAR_USER_AGENT}"
        );
        assert!(
            !cfg.calendar.enabled && !cfg.calendar.crawls(),
            "the calendar is off unless the file turns it on"
        );
        assert_eq!(
            (cfg.calendar.run_at, cfg.calendar.auto_apply),
            (
                NaiveTime::from_hms_opt(20, 30, 0).unwrap(),
                AutoApply::NewYearCrossChecked
            )
        );
        assert_eq!(cfg.calendar_dir(), PathBuf::from("data/quote").join("calendar"));
        assert_eq!(
            cfg.admin_query,
            AdminQueryConfig::default(),
            "the documented [admin_query] is the defaults"
        );
        let inst = &cfg.markets.cna.instruments;
        let no_endpoints = InstrumentsConfig {
            eastmoney: InstrumentsEastmoney::default(),
            sina: InstrumentsSina::default(),
            ..inst.clone()
        };
        assert_eq!(
            no_endpoints,
            InstrumentsConfig::default(),
            "the documented [markets.cna.instruments] is the defaults, with example endpoints"
        );
        assert_eq!(
            (
                InstrumentsEastmoney::default().clist_url,
                InstrumentsSina::default().node_url
            ),
            (String::new(), String::new()),
            "no default endpoint"
        );
        assert!(
            !inst.enabled && !inst.boards.contains(&Board::Bse),
            "off, and the Beijing Stock Exchange is not collected"
        );
        assert_eq!(
            (inst.fetch_at, inst.confirm_at, inst.deadline),
            (
                NaiveTime::from_hms_opt(8, 0, 0).unwrap(),
                NaiveTime::from_hms_opt(9, 20, 0),
                NaiveTime::from_hms_opt(15, 0, 0).unwrap()
            )
        );
        assert_eq!(
            (inst.source, inst.fallback, inst.exdiv),
            (
                InstrumentSourceKind::File,
                InstrumentSourceKind::None,
                ExdivSourceKind::File
            ),
            "recorded files, no network"
        );
        assert!(
            InstrumentSourceKind::Eastmoney.is_vendor()
                && InstrumentSourceKind::Sina.is_vendor()
                && !InstrumentSourceKind::File.is_vendor()
                && ExdivSourceKind::Eastmoney.is_vendor()
                && !ExdivSourceKind::File.is_vendor()
        );
        assert_eq!(inst.limits, LimitCfg::default());
        assert_eq!(
            (1..=7).map(|n| inst.retry_after_min(n)).collect::<Vec<_>>(),
            [1, 2, 4, 8, 15, 15, 15]
        );
        assert_eq!(
            inst.breaker.breaker_config(),
            BreakerConfig {
                trip_after: 3,
                block_statuses: vec![403, 429, 456],
                backoff_initial_s: 30,
                backoff_max_s: 600
            }
        );
        assert!(!cfg.admin_query.enabled && cfg.admin_query.allows("system") && !cfg.admin_query.allows("intruder"));
        assert_eq!(cfg.redundant_channel.resolve(LABEL_INTAKE).ack_batch_size, 16);
        // An empty file is the defaults, and they are valid.
        let empty: QuoteConfig = toml::from_str("").unwrap();
        empty.validate().unwrap();
        assert_eq!(empty.listener.bind, "127.0.0.1:9130");
        assert_eq!(empty.registry.subscribers.len(), 4);
        assert_eq!(
            (
                empty.markets.cna.source.kind,
                empty.markets.cna.source.fallback.as_slice()
            ),
            (SourceKind::File, [].as_slice()),
            "the file source, no fallback unless configured"
        );
        let e = &empty.markets.cna.source;
        assert_eq!(
            [
                SourceKind::Tencent,
                SourceKind::Eastmoney,
                SourceKind::Sina,
                SourceKind::Sse
            ]
            .map(|k| e.endpoint(k)),
            [Some(("", "")); 4],
            "no endpoint and no referer by default"
        );
        assert_eq!(e.user_agent, DEFAULT_USER_AGENT);
        assert_eq!(empty.markets.cna.breaker, SourceBreakers::default());
        let names: Vec<&str> = SourceKind::ALL.iter().map(|k| k.as_str()).collect();
        assert_eq!(names, ["tencent", "eastmoney", "sina", "file", "scripted", "sse"]);
        for kind in names {
            let cfg: QuoteConfig = toml::from_str(&format!("[markets.cna.source]\nkind = \"{kind}\"\n")).unwrap();
            assert_eq!(cfg.markets.cna.source.kind.as_str(), kind);
            assert_eq!(SourceKind::from_name(kind), Some(cfg.markets.cna.source.kind));
        }
        assert_eq!(SourceKind::from_name("tushare"), None);
        assert!(SourceKind::Tencent.is_http() && SourceKind::Sse.is_http() && !SourceKind::File.is_http());
        let vendors: Vec<&str> = SourceKind::ALL
            .iter()
            .filter(|k| k.is_vendor())
            .map(|k| k.as_str())
            .collect();
        assert_eq!(
            vendors,
            ["tencent", "eastmoney", "sina"],
            "the exchange source is not a vendor source"
        );
        let authorities: Vec<&str> = SourceKind::ALL
            .iter()
            .filter(|k| k.is_authority())
            .map(|k| k.as_str())
            .collect();
        assert_eq!(authorities, ["sse"], "the exchange source alone");
        assert!(
            SourceKind::is_authority_name("sse")
                && !SourceKind::is_authority_name("tencent")
                && !SourceKind::is_authority_name("main")
        );
    }

    /// The exchange source is never part of the chain: as the primary or a fallback the
    /// configuration is refused, with what to set instead.
    #[test]
    fn the_exchange_source_is_refused_in_the_chain() {
        for text in [
            "[markets.cna.source]\nkind = \"sse\"\n",
            "[markets.cna.source]\nkind = \"tencent\"\nfallback = \"sse\"\n",
            "[markets.cna.source]\nkind = \"tencent\"\nfallback = [\"eastmoney\", \"sse\"]\n",
        ] {
            let cfg: QuoteConfig = toml::from_str(text).unwrap();
            let err = cfg.validate().expect_err(text);
            assert!(
                err.contains(
                    "[markets.cna.source] kind and fallback cannot name sse: it serves one exchange (Shanghai)"
                ),
                "{text}: {err}"
            );
            assert!(err.contains("[markets.cna.revise]"), "{err}");
        }
        // Its own section is accepted beside any chain.
        let cfg: QuoteConfig = toml::from_str("[markets.cna.source]\nkind = \"file\"\n[markets.cna.source.sse]\nbase_url = \"http://127.0.0.1:1/v1/sh1/mink\"\nrequest_timeout_ms = 3000\n").unwrap();
        cfg.validate().unwrap();
        assert_eq!(cfg.markets.cna.source.timeout_of(SourceKind::Sse), 3_000);
        assert_eq!(
            cfg.markets.cna.breaker.of(SourceKind::Sse),
            BreakerConfig::default(),
            "no breaker section of its own"
        );
    }

    /// `[markets.cna.revise]`: an exchange source, a retry pause, `at` not before the close
    /// sweep's deadline and before `give_up_at`; the timing is checked while it is enabled.
    #[test]
    fn the_revision_settings_are_checked() {
        let ok: QuoteConfig = toml::from_str(
            "[markets.cna.revise]\nenabled = true\nat = \"15:30\"\nretry_s = 60\ngive_up_at = \"19:00\"\n[markets.cna.source.sse]\nbase_url = \"https://example.invalid/mink\"\n"
        ).unwrap();
        ok.validate().unwrap();
        // Enabled without the exchange's endpoint: refused, naming the key.
        let no_url: QuoteConfig = toml::from_str("[markets.cna.revise]\nenabled = true\n").unwrap();
        let err = no_url.validate().unwrap_err();
        assert!(
            err.contains("[markets.cna.revise] enabled: [markets.cna.source.sse] base_url must be set"),
            "{err}"
        );
        assert_eq!(
            (ok.markets.cna.revise.at, ok.markets.cna.revise.give_up_at),
            (
                NaiveTime::from_hms_opt(15, 30, 0).unwrap(),
                NaiveTime::from_hms_opt(19, 0, 0).unwrap()
            )
        );
        let bad = [
            (
                "[markets.cna.revise]\nsource = \"tencent\"\n",
                "[markets.cna.revise] source \"tencent\" must be an exchange source (sse)",
            ),
            (
                "[markets.cna.revise]\nenabled = true\nretry_s = 0\n",
                "retry_s must be at least 1",
            ),
            (
                "[markets.cna.revise]\nenabled = true\nat = \"15:10\"\n",
                "must not be before [markets.cna.schedule] close_sweep_deadline 15:20:00",
            ),
            (
                "[markets.cna.revise]\nenabled = true\ngive_up_at = \"15:20\"\n",
                "need at < give_up_at",
            ),
            (
                "[markets.cna.revise]\nenabled = true\n[markets.cna.schedule]\nclose_sweep_deadline = \"15:30\"\n",
                "close_sweep_deadline 15:30:00",
            ),
        ];
        for (text, needle) in bad {
            let cfg: QuoteConfig = toml::from_str(text).unwrap_or_else(|e| panic!("{text}: {e}"));
            let err = cfg.validate().expect_err(text);
            assert!(err.contains(needle), "{text}: {err}");
        }
        // Disabled, the timing is not checked.
        let off: QuoteConfig = toml::from_str("[markets.cna.revise]\nat = \"15:10\"\nretry_s = 0\n").unwrap();
        off.validate().unwrap();
        for text in [
            "[markets.cna.revise]\nat = \"3pm\"\n",
            "[markets.cna.revise]\nsource = \"szse\"\n",
            "[markets.cna.revise]\nretry = 5\n",
        ] {
            assert!(toml::from_str::<QuoteConfig>(text).is_err(), "{text}");
        }
    }

    /// Endpoints of the three vendor kinds, for configurations that name them.
    const VENDOR_ENDPOINTS: &str =
        "[markets.cna.source.tencent]\nbase_url = \"https://example.invalid/t\"\n[markets.cna.source.eastmoney]\nbase_url = \"https://example.invalid/e\"\n[markets.cna.source.sina]\nbase_url = \"https://example.invalid/s\"\n";

    /// Validates a configuration that names vendor sources with their endpoints: accepted in a
    /// build with the vendor sources, refused with the feature's name in one without.
    fn validate_vendor(cfg: &QuoteConfig, what: &str) {
        match (cfg.validate(), VENDOR_SOURCES) {
            (Ok(()), true) => {}
            (Err(e), false)
                if e.contains(VENDOR_FEATURE) && e.contains("--features kunlun-quote/cn-vendor-sources") => {}
            (r, _) => panic!("{what}: {r:?}"),
        }
    }

    /// `fallback` is one kind as a string or a ranked list.
    #[test]
    fn fallback_is_a_string_or_a_list() {
        let chain = |text: &str| -> Vec<SourceKind> {
            let cfg: QuoteConfig =
                toml::from_str(&format!("{text}{VENDOR_ENDPOINTS}")).unwrap_or_else(|e| panic!("{text}: {e}"));
            validate_vendor(&cfg, text);
            cfg.markets.cna.source.kinds()
        };
        assert_eq!(
            chain("[markets.cna.source]\nkind = \"eastmoney\"\nfallback = \"sina\"\n"),
            [SourceKind::Eastmoney, SourceKind::Sina]
        );
        assert_eq!(
            chain("[markets.cna.source]\nkind = \"tencent\"\nfallback = [\"sina\"]\n"),
            [SourceKind::Tencent, SourceKind::Sina]
        );
        assert_eq!(
            chain("[markets.cna.source]\nkind = \"tencent\"\nfallback = [\"sina\", \"eastmoney\"]\n"),
            [SourceKind::Tencent, SourceKind::Sina, SourceKind::Eastmoney],
            "the list's order is the rank"
        );
        assert_eq!(
            chain("[markets.cna.source]\nkind = \"tencent\"\nfallback = []\n"),
            [SourceKind::Tencent]
        );
        assert_eq!(
            chain("[markets.cna.source]\nkind = \"tencent\"\nfallback = [\"eastmoney\", \"sina\", \"file\"]\n"),
            [
                SourceKind::Tencent,
                SourceKind::Eastmoney,
                SourceKind::Sina,
                SourceKind::File
            ],
            "three fallbacks"
        );
        for text in [
            "[markets.cna.source]\nfallback = \"tushare\"\n",
            "[markets.cna.source]\nfallback = [\"sina\", 3]\n",
            "[markets.cna.source]\nfallback = 3\n",
            "[markets.cna.source]\nfallback = [[\"sina\"]]\n",
        ] {
            assert!(toml::from_str::<QuoteConfig>(text).is_err(), "{text}");
        }
    }

    #[test]
    fn unknown_fields_are_rejected() {
        for text in [
            "[quote]\ndatadir = \"x\"\n",
            "[registry.subscribers.position]\nmax_symbols = 1\nlease_ms = 5\n",
            "[markets.cna.schedule]\ncycle = 300\n",
            "[retention]\nsubscription_stale_days = 1\n",
            "[markets.fx]\nbridge = \"mt5\"\n",
            "[markets.cna.source]\nkind = \"tushare\"\n",
            "[markets.cna.source.eastmoney]\nurl = \"https://x\"\n",
            "[markets.cna.source.tencent]\nurl = \"https://x\"\n",
            "[markets.cna.source.file]\nrequest_timeout_ms = 1000\n",
            "[markets.cna.breaker.eastmoney]\ntrip = 1\n",
            "[markets.cna.breaker.file]\ntrip_after = 1\n",
            "[markets.cna.breaker.sse]\ntrip_after = 1\n",
            "[markets.cna.source.sse]\nreferer = \"https://example.invalid/\"\n",
            "[calendar]\nfallback_file = \"cna_holidays.txt\"\n",
            "[calendar]\nauto_apply = \"always\"\n",
            "[calendar]\nrun_at = \"8:30pm\"\n",
            "[admin_query]\nallowed = [\"system\"]\n",
            "[markets.cna.instruments]\nboards = [\"nasdaq\"]\n",
            "[markets.cna.instruments]\nsource = \"tencent\"\n",
            "[markets.cna.instruments]\nfetch_at = \"8am\"\n",
            "[markets.cna.instruments]\ncross_check = \"tencent\"\n",
            "[markets.cna.instruments.limits]\nst = 5\n",
        ] {
            assert!(toml::from_str::<QuoteConfig>(text).is_err(), "{text}");
        }
    }

    #[test]
    fn invalid_values_are_rejected() {
        let bad = [
            ("[markets.cna.schedule]\ncycle_s = 400\n", "cycle_s"),
            ("[markets.cna.schedule]\nbar_period_s = 60\n", "bar_period_s"),
            ("[markets.cna.schedule]\nmin_interval_ms = 0\n", "min_interval_ms"),
            ("[markets.cna.schedule]\nreserve_pct = 100\n", "reserve_pct"),
            ("[markets.cna.schedule]\njitter_pct = 60\n", "jitter_pct"),
            ("[markets.cna.schedule]\ninitial_bars = 300\n", "initial_bars"),
            ("[markets.cna.schedule]\nhistory_bars = 40\n", "history_bars"),
            ("[markets.cna.schedule]\nhistory_bars = 10001\n", "history_bars"),
            ("[markets.cna.source]\nhistory_timeout_ms = 1000\n", "history_timeout_ms"),
            ("[markets.cna.schedule]\nclose_sweep_deadline = \"14:59\"\n", "close_sweep_deadline"),
            ("[markets.cna.schedule]\nsettle_s = 300\n", "settle_s"),
            ("[markets.cna]\ntimezone = \"Nowhere/City\"\n", "time zone"),
            ("[markets.cna]\nsessions = [ { start = \"09:15\", end = \"09:25\", kind = \"opening_auction\" } ]\n", "continuous"),
            ("[markets.cna]\nwatchlist = [\"60 0519\"]\n", "watchlist"),
            ("[markets.cna]\nenabled = false\n", "without any market"),
            ("[markets.cna.source.eastmoney]\nbase_url = \"ftp://x\"\n", "[markets.cna.source.eastmoney] base_url"),
            ("[markets.cna.source.sina]\nbase_url = \"x\"\n", "[markets.cna.source.sina] base_url"),
            ("[markets.cna.source]\nkind = \"file\"\nbars_dir = \"\"\n", "bars_dir"),
            ("[markets.cna.source]\nkind = \"scripted\"\nfallback = \"file\"\nbars_dir = \"\"\n", "bars_dir"),
            ("[markets.cna.source]\nfallback = \"file\"\n", "(file appears twice)"),
            ("[markets.cna.source]\nkind = \"sina\"\nfallback = \"sina\"\n", "fallback must name kinds other than kind and each other (sina appears twice)"),
            ("[markets.cna.source]\nkind = \"tencent\"\nfallback = [\"eastmoney\", \"tencent\"]\n", "(tencent appears twice)"),
            ("[markets.cna.source]\nkind = \"tencent\"\nfallback = [\"sina\", \"sina\"]\n", "(sina appears twice)"),
            ("[markets.cna.source]\nkind = \"scripted\"\nfallback = [\"tencent\", \"eastmoney\", \"sina\", \"file\"]\n", "at most 3"),
            ("[markets.cna.source]\nfallback = \"sina\"\nuser_agent = \" \"\n", "user_agent"),
            ("[markets.cna.source]\nkind = \"file\"\nfallback = \"tencent\"\nuser_agent = \"\"\n", "user_agent"),
            ("[markets.cna.source.eastmoney]\nrequest_timeout_ms = 0\n", "[markets.cna.source.eastmoney] request_timeout_ms must be greater than zero"),
            ("[markets.cna.source]\nfallback = \"sina\"\n[markets.cna.source.sina]\nrequest_timeout_ms = 70000\n", "history_timeout_ms must be at least the request timeout of every source (70000 ms)"),
            ("[markets.cna.source.tencent]\nbase_url = \"example.invalid/kline\"\n", "[markets.cna.source.tencent] base_url"),
            ("[markets.cna.source.sse]\nbase_url = \"example.invalid/mink\"\n", "[markets.cna.source.sse] base_url"),
            ("[markets.cna.source.sse]\nrequest_timeout_ms = 0\n", "[markets.cna.source.sse] request_timeout_ms must be greater than zero"),
            ("[markets.cna.breaker]\nblock_statuses = [200]\n", "block_statuses"),
            ("[markets.cna.breaker]\nbackoff_initial_s = 700\n", "backoff_initial_s"),
            ("[markets.cna.breaker.eastmoney]\nbackoff_initial_s = 900\n", "[markets.cna.breaker.eastmoney] need 0 < backoff_initial_s <= backoff_max_s"),
            ("[markets.cna.breaker.sina]\ntrip_after = 0\n", "[markets.cna.breaker.sina] trip_after"),
            ("[markets.cna.breaker.tencent]\nblock_statuses = [200]\n", "[markets.cna.breaker.tencent] block_statuses"),
            ("[markets.fx]\nenabled = true\n", "FX"),
            ("[registry.subscribers.\"bad name\"]\nmax_symbols = 1\n", "name"),
            ("[registry.subscribers.position]\nmax_symbols = 0\n", "max_symbols"),
            ("[registry.subscribers.account]\nmax_symbols = 0\n", "[registry.subscribers.account] max_symbols"),
            ("[registry.subscribers.position]\nmax_symbols = 1\ntier = 0\n", "[registry.subscribers.position] tier must be 1 to 3"),
            ("[registry.subscribers.position]\nmax_symbols = 1\ntier = 4\n", "[registry.subscribers.position] tier must be 1 to 3"),
            ("[hub]\nmax_catch_up_bars = 0\n", "max_catch_up_bars"),
            ("[listener]\nqueue_capacity = 0\n", "queue_capacity"),
            ("[retention]\nfetch_log_days = 0\n", "fetch_log_days"),
            ("[retention]\ncna_bar_days = 40000\n", "36500"),
            ("[database]\nbackend = \"mysql\"\n", "KUNLUN_QUOTE_DB_PASSWORD"),
            ("[database]\nbackend = \"mysql\"\npassword = \"p@ss\"\n", "password may only contain"),
            ("[database]\nmigrations_table = \"quote-migrations\"\n", "migrations_table"),
            ("[database]\nsqlite_path = \"\"\n", "sqlite_path"),
            ("[database.buffer]\nprobe_interval_ms = 0\n", "probe_interval_ms"),
            ("[database]\nbackend = \"mysql\"\npassword = \"x\"\n[database.buffer]\npath = \"\"\n", "path"),
            ("[calendar]\nenabled = true\n", "[calendar] sse_list_url must be set while enabled and crawl are true"),
            ("[calendar]\nenabled = true\nsse_list_url = \"https://example.invalid/list/\"\n", "[calendar] sse_base_url must be set"),
            (
                "[calendar]\nenabled = true\nsse_list_url = \"https://example.invalid/list/\"\nsse_base_url = \"https://example.invalid\"\n",
                "[calendar] szse_month_url must be set",
            ),
            ("[calendar]\nsse_list_url = \" \"\nenabled = true\n", "sse_list_url"),
            ("[calendar]\nsse_base_url = \"ftp://example.invalid\"\n", "sse_base_url"),
            ("[calendar]\nszse_month_url = \"https://example.invalid/month\"\n", "{month}"),
            ("[calendar]\nuser_agent = \" \"\n", "user_agent"),
            ("[calendar]\nrequest_timeout_ms = 0\n", "request_timeout_ms"),
            ("[calendar]\nmax_list_pages = 6\n", "max_list_pages"),
            ("[calendar]\nrun_day = 0\n", "run_day"),
            ("[calendar]\nrun_day = 29\n", "run_day"),
            ("[calendar]\ndecember_daily_from = 0\n", "december_daily_from"),
            ("[calendar]\ndecember_daily_from = 32\n", "december_daily_from"),
            ("[admin_query]\nclients = [\"sys tem\"]\n", "[admin_query] client"),
            ("[admin_query]\nclients = [\"\"]\n", "[admin_query] client"),
            ("[admin_query]\nenabled = true\nclients = []\n", "clients must not be empty"),
            ("[markets.cna.instruments]\nconfirm_at = \"07:59\"\n", "fetch_at < confirm_at < deadline"),
            ("[markets.cna.instruments]\nconfirm_at = \"15:30\"\n", "fetch_at < confirm_at < deadline"),
            ("[markets.cna.instruments]\nconfirm_at = \"\"\ndeadline = \"07:00\"\n", "fetch_at < deadline"),
            ("[markets.cna.instruments]\nretry_minutes = []\n", "retry_minutes"),
            ("[markets.cna.instruments]\nretry_minutes = [1, 0]\n", "retry_minutes"),
            ("[markets.cna.instruments]\nboards = []\n", "boards"),
            ("[markets.cna.instruments]\nboards = [\"star\", \"star\"]\n", "repeat star"),
            ("[markets.cna.instruments]\nsource = \"none\"\n", "source must be"),
            ("[markets.cna.instruments]\nfallback = \"file\"\n", "fallback must be another source than source (file)"),
            ("[markets.cna.instruments]\nsource = \"sina\"\nfallback = \"sina\"\n", "fallback must be another source"),
            ("[markets.cna.instruments]\nmin_interval_ms = 0\n", "min_interval_ms"),
            ("[markets.cna.instruments]\njitter_pct = 51\n", "jitter_pct"),
            ("[markets.cna.instruments]\nkeep_days = 0\n", "keep_days"),
            (
                "[markets.cna.instruments]\nindustries = \"file\"\nindustries_at = \"14:59\"\n",
                "industries_at must not be before deadline",
            ),
            ("[markets.cna.instruments]\nindustries_days = 0\n", "industries_days"),
            ("[markets.cna.instruments.sina]\ntree_url = \"example.invalid\"\n", "tree_url"),
            ("[markets.cna.instruments]\nmax_change_pct = 101\n", "max_change_pct"),
            ("[markets.cna.instruments]\nsource = \"file\"\nfiles_dir = \"\"\n", "files_dir"),
            ("[markets.cna.instruments.eastmoney]\nclist_url = \"example.invalid\"\n", "clist_url"),
            ("[markets.cna.instruments.limits]\nstar = 0\n", "[markets.cna.instruments.limits] star"),
            ("[markets.cna.instruments.breaker]\ntrip_after = 0\n", "trip_after"),
            ("[markets.cna.instruments.breaker]\nbackoff_ms = [30000]\n", "backoff_ms"),
            ("[markets.cna.instruments.breaker]\nbackoff_ms = [600000, 30000]\n", "backoff_ms"),
            ("[markets.cna.instruments.breaker]\nblock_statuses = [200]\n", "block_statuses"),
        ];
        for (text, needle) in bad {
            let cfg: QuoteConfig = toml::from_str(text).unwrap_or_else(|e| panic!("{text}: {e}"));
            let err = cfg.validate().expect_err(text);
            assert!(err.contains(needle), "{text}: {err}");
        }
        // MySQL with a password is accepted; without the buffer its path may be empty.
        let cfg: QuoteConfig = toml::from_str(
            "[database]\nbackend = \"mysql\"\npassword = \"x\"\n[database.buffer]\nenabled = false\npath = \"\"\n",
        )
        .unwrap();
        cfg.validate().unwrap();
        assert!(!cfg.database.buffered());
        // History off, equal to the initial bars, and at its bound are accepted.
        for n in [0, 48, MAX_HISTORY_BARS] {
            let cfg: QuoteConfig = toml::from_str(&format!("[markets.cna.schedule]\nhistory_bars = {n}\n")).unwrap();
            cfg.validate().unwrap();
        }
        // 600 and 900 are accepted cycles.
        for c in [600, 900] {
            let cfg: QuoteConfig = toml::from_str(&format!("[markets.cna.schedule]\ncycle_s = {c}\n")).unwrap();
            cfg.validate().unwrap();
        }
        // Without an HTTP source the user agent is not needed; any two different kinds pair.
        let cfg: QuoteConfig = toml::from_str("[markets.cna.source]\nkind = \"file\"\nuser_agent = \"\"\n").unwrap();
        cfg.validate().unwrap();
        let cfg: QuoteConfig =
            toml::from_str("[markets.cna.source]\nkind = \"scripted\"\nfallback = \"scripted\"\n").unwrap();
        assert!(cfg.validate().is_err());
        let text = format!("[markets.cna.source]\nkind = \"sina\"\nfallback = \"eastmoney\"\n{VENDOR_ENDPOINTS}");
        validate_vendor(&toml::from_str(&text).unwrap(), &text);
        // A per-source timeout up to history_timeout_ms; a source outside the chain does not
        // count; overrides within the shared bounds.
        let outside: QuoteConfig = toml::from_str("[markets.cna.source.sina]\nrequest_timeout_ms = 70000\n").unwrap();
        outside.validate().unwrap();
        let cfg: QuoteConfig = toml::from_str(
            "[markets.cna.source]\nhistory_timeout_ms = 60000\n[markets.cna.source.sina]\nrequest_timeout_ms = 60000\n[markets.cna.breaker.tencent]\ntrip_after = 1\nblock_statuses = []\n"
        ).unwrap();
        cfg.validate().unwrap();
        assert_eq!(
            cfg.markets.cna.breaker.of(SourceKind::Tencent),
            BreakerConfig {
                trip_after: 1,
                block_statuses: vec![],
                ..BreakerConfig::default()
            }
        );
        // The instrument master: no confirmation, the Beijing Stock Exchange, recorded files.
        let cfg: QuoteConfig = toml::from_str("[markets.cna.instruments]\nenabled = true\nconfirm_at = \"\"\nboards = [\"sse_main\", \"bse\"]\nsource = \"file\"\nfallback = \"none\"\nexdiv = \"file\"\n").unwrap();
        cfg.validate().unwrap();
        let inst = &cfg.markets.cna.instruments;
        assert_eq!(
            (inst.confirm_at, inst.boards.as_slice(), inst.uses_files()),
            (None, [Board::SseMain, Board::Bse].as_slice(), true)
        );
        let cfg: QuoteConfig =
            toml::from_str("[markets.cna.instruments]\nsource = \"sina\"\nfallback = \"eastmoney\"\n").unwrap();
        cfg.validate().unwrap();
        // Admin queries off may name nobody; on, any valid names.
        for text in [
            "[admin_query]\nclients = []\n",
            "[admin_query]\nenabled = true\nclients = [\"system\", \"ops-tool_2\"]\n",
        ] {
            let cfg: QuoteConfig = toml::from_str(text).unwrap();
            cfg.validate().unwrap_or_else(|e| panic!("{text}: {e}"));
        }
        // The calendar's bounds are accepted; without crawling neither the sites nor the user
        // agent are needed.
        for text in [
            "[calendar]\nenabled = true\nrun_day = 28\ndecember_daily_from = 31\nmax_list_pages = 0\nmin_interval_ms = 0\nsse_list_url = \"https://example.invalid/list/\"\nsse_base_url = \"https://example.invalid\"\nszse_month_url = \"https://example.invalid/month?month={month}\"\n",
            "[calendar]\nenabled = true\ncrawl = false\nuser_agent = \"\"\nauto_apply = \"never\"\nprovisional_new_year = false\n",
            "[calendar]\ncrawl = true\n",
        ] {
            let cfg: QuoteConfig = toml::from_str(text).unwrap();
            cfg.validate().unwrap_or_else(|e| panic!("{text}: {e}"));
        }
    }

    /// No HTTP source has a default endpoint, and the vendor sources need their feature: a
    /// configuration that uses one is refused at validation, naming the key or the feature; one
    /// that only describes it (a section outside the chain, a master that is off) is accepted.
    #[test]
    fn vendor_sources_need_their_feature_and_endpoints() {
        let refused = |text: &str, needles: &[&str]| {
            let cfg: QuoteConfig = toml::from_str(text).unwrap_or_else(|e| panic!("{text}: {e}"));
            let err = cfg.validate().expect_err(text);
            assert!(needles.iter().all(|n| err.contains(n)), "{text}: {err}");
        };
        let missing_feature = [VENDOR_FEATURE, "--features kunlun-quote/cn-vendor-sources"];
        for (kind, role) in [("tencent", "kind"), ("eastmoney", "kind"), ("sina", "kind")] {
            let text = format!("[markets.cna.source]\nkind = \"{kind}\"\n");
            let section = format!("[markets.cna.source.{kind}] base_url must be set");
            let prefix = format!("[markets.cna.source] {role} \"{kind}\"");
            if VENDOR_SOURCES {
                refused(&text, &[&prefix, &section]);
            } else {
                refused(&text, &[&prefix, missing_feature[0], missing_feature[1]]);
            }
            let fallback = format!("[markets.cna.source]\nkind = \"file\"\nfallback = \"{kind}\"\n");
            refused(&fallback, &[&format!("[markets.cna.source] fallback \"{kind}\"")]);
        }
        // The instrument master: refused only while enabled.
        for (text, needle) in [
            (
                "[markets.cna.instruments]\nenabled = true\nsource = \"eastmoney\"\n",
                "needs [markets.cna.instruments.eastmoney] clist_url",
            ),
            (
                "[markets.cna.instruments]\nenabled = true\nfallback = \"sina\"\n",
                "needs [markets.cna.instruments.sina] node_url",
            ),
            (
                "[markets.cna.instruments]\nenabled = true\nexdiv = \"eastmoney\"\n",
                "needs [markets.cna.instruments.eastmoney] exdiv_url",
            ),
            (
                "[markets.cna.instruments]\nenabled = true\nindustries = \"sina\"\n\
                 [markets.cna.instruments.sina]\nnode_url = \"https://example.invalid/node\"\n",
                "needs [markets.cna.instruments.sina] tree_url",
            ),
        ] {
            if VENDOR_SOURCES {
                refused(text, &[needle]);
            } else {
                refused(text, &missing_feature);
            }
            let off = text.replace("enabled = true\n", "");
            toml::from_str::<QuoteConfig>(&off)
                .unwrap()
                .validate()
                .unwrap_or_else(|e| panic!("{off}: {e}"));
        }
        let all = "[markets.cna.instruments]\nenabled = true\nsource = \"eastmoney\"\nfallback = \"sina\"\nexdiv = \"eastmoney\"\nindustries = \"sina\"\n\
                   [markets.cna.instruments.eastmoney]\nclist_url = \"https://example.invalid/clist\"\nexdiv_url = \"https://example.invalid/exdiv\"\n\
                   [markets.cna.instruments.sina]\nnode_url = \"https://example.invalid/node\"\ntree_url = \"https://example.invalid/tree\"\n";
        validate_vendor(&toml::from_str(all).unwrap(), all);
        // The exchange source needs no feature, only its endpoint.
        let cfg: QuoteConfig =
            toml::from_str("[markets.cna.source.sse]\nbase_url = \"https://example.invalid/mink\"\n").unwrap();
        assert_eq!(cfg.markets.cna.source.require(SourceKind::Sse), Ok(()));
        let err = QuoteConfig::default()
            .markets
            .cna
            .source
            .require(SourceKind::Sse)
            .unwrap_err();
        assert!(err.contains("[markets.cna.source.sse] base_url must be set"), "{err}");
        for kind in [SourceKind::File, SourceKind::Scripted] {
            assert_eq!(
                QuoteConfig::default().markets.cna.source.require(kind),
                Ok(()),
                "{kind:?}"
            );
        }
        assert_eq!(VENDOR_SOURCES, cfg!(feature = "cn-vendor-sources"));
    }

    #[test]
    fn paths_resolve_against_the_file() {
        let mut cfg: QuoteConfig = toml::from_str(&sample()).unwrap();
        cfg.base_dir = PathBuf::from("/etc/kunlun/quote");
        assert_eq!(
            cfg.instruments_path(),
            Some(PathBuf::from("/etc/kunlun/quote").join("../instruments.toml"))
        );
        assert_eq!(
            cfg.holidays_path(),
            Some(PathBuf::from("/etc/kunlun/quote").join("cna_holidays.txt"))
        );
        assert_eq!(cfg.bars_dir(), PathBuf::from("/etc/kunlun/quote").join("bars_fixture"));
        assert_eq!(
            cfg.instruments_dir(),
            PathBuf::from("/etc/kunlun/quote").join("instruments_fixture")
        );
        cfg.markets.cna.holidays_file = PathBuf::new();
        cfg.quote.instruments = PathBuf::new();
        assert_eq!((cfg.holidays_path(), cfg.instruments_path()), (None, None));
    }
}
