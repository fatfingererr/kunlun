//! kunlun-chan (昆仑酱): an AI trading partner. The window is the trading App's chart, order forms
//! and tables (the `kunlun-trading-app` library) arranged in three columns around the character.
//!
//! The rules that decide, parse or schedule never touch egui or the network and take the time as an
//! argument; only `app` and `ui` draw.

pub mod ai_setup;
pub mod app;
pub mod brain;
pub mod build_info;
pub mod chan;
pub mod character;
pub mod config;
pub mod explain_ai;
pub mod explain_stage;
pub mod i18n;
pub mod layout;
pub mod sound;
pub mod ui;
pub mod workspace;
