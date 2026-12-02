//! Parts shared by every market.
//!
//! | Module | Contents |
//! |---|---|
//! | [`module`] | [`module::MarketModule`]: what the core needs from a market module |
//! | [`registry`] | [`registry::Registry`]: subscriptions until removed, the subscriber allowlist, orphans |
//! | [`hub`] | [`hub::Hub`]: one session per subscriber, numbered pushes, routing of market events |
//! | [`server`] | [`server::ControlServer`]: the listener's worker for control requests (`0x15`), queries (`0x14`) and admin queries (`0x1A`) |
//! | [`admin`] | Administration HTTP interface |
//! | [`clock`] | [`clock::Clock`]: the wall clock every part reads |
//!
//! A market's fetch status (`/admin/fetch`, the K31 `fetch_status` query) is
//! [`kunlun_common::quote::admin::FetchStatus`].

pub mod admin;
pub mod clock;
pub mod hub;
pub mod module;
pub mod registry;
pub mod server;
