//! kunlun-trading-app as a library: the application of the `kunlun-trading-app` executable and the
//! building blocks other windows draw from. `main.rs` is the executable's shell (arguments,
//! settings, logging, update start-up, the window); everything else lives here.

// Lints that apply only to items a library exports. They are allowed here, once, so that the
// modules need no per-item attributes.
#![allow(
    // `pub fn len` of the order book, bar cache, fill marks, log buffer, report log and saved master
    clippy::len_without_is_empty
)]

pub mod app;
pub mod bridge;
pub mod build_info;
pub mod config;
pub mod fonts;
pub mod i18n;
pub mod logging;
pub mod model;
pub mod theme;
pub mod ui;
pub mod update;
