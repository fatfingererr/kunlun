//! Market-data subscriptions served by the gateway (`[market]`).
//!
//! Clients subscribe per connection with `MarketSubscribe` / `MarketUnsubscribe` (`0x20`,
//! `0x21`); the gateway answers them itself and pushes `MarketData` / `MarketNotice` (`0xA1`,
//! `0xA3`). Toward kunlun-quote the gateway is a single subscriber (K22, subscriber `gateway`)
//! whose set is the union of every connection's symbols.
//!
//! | Module | Purpose |
//! |---|---|
//! | [`hub`] | Connections × symbols, reference counts across connections, latest values, fan-out |
//! | [`quote_link`] | K22: the shared subscription client, its desired set, and its events into the hub |

pub mod hub;
pub mod quote_link;

pub use hub::{MarketHub, MarketMetrics};
pub use quote_link::QuoteLink;
