//! Market modules. Each market owns its data model, how its data is obtained, its schedule and
//! sessions, its source adapters and its storage; the core only routes subscriptions and events.
//!
//! | Module | Market |
//! |---|---|
//! | [`cna`] | A-shares: 5-minute bars polled from an HTTP source on a schedule, and the daily instrument master |
//! | [`fx`] | FX: configuration section only (`[markets.fx] enabled = false`) |

pub mod cna;
pub mod fx;
