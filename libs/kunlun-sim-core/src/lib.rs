//! Simulation engine core shared by every market.
//!
//! One actor per market (tokio task + mpsc) owns the order book; each market only
//! provides its [`MarketRules`] (exchange inference, market-specific checks). The core
//! implements fill-at-price, partial fills, IOC/FOK, delayed fills, cancel/replace,
//! journal replay, DAY expiry at day rollover, and a reproducible chaos mode; with
//! `fill_mode = "quote_bar"` orders instead fill on complete bars of the quote service, bounded
//! by the bars' volume ([`bar_match`], [`BarSink`], [`Interest`]).
//!
//! | Module | Contents |
//! |---|---|
//! | [`engine`] | [`SimEngine`] (`TradingEngine` implementation), the actor and the order book; [`BarSink`] and the [`Interest`] of bar-driven matching |
//! | [`config`] | [`SimConfig`] (fill mode, fill delay, partial fill ratio, session check, reference prices, chaos, [`QuoteBarConfig`]) |
//! | [`chaos`] | [`ChaosConfig`], [`ChaosRoller`] (seeded outcome sampling) |
//! | [`bar_match`] | Bar-driven matching as pure functions: eligible bars, the touch rule, volume pools shared by price then time priority, lot rounding, immediate orders on the latest complete bar |
//!
//! Market crates (`kunlun-sim-fx`, `kunlun-sim-cna`) depend on this crate and only add
//! their rules.

pub mod bar_match;
pub mod chaos;
pub mod config;
pub mod engine;

pub use chaos::{ChaosConfig, ChaosRoller, Outcome};
pub use config::{CancelMode, FillMode, MarketOrderMode, QuoteBarConfig, SimConfig};
pub use engine::{system_clock, BarSink, Clock, Interest, MarketRules, SimEngine, EXPIRED_AT_CLOSE};
