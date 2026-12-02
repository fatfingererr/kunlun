//! Query interfaces.
//!
//! - [`admin`]: loopback administration HTTP (`/health`, `/ready`, `/metrics`, `/admin/*`).
//! - [`client`]: K15 client position queries forwarded by dispatch (query kinds 5–9: positions,
//!   PnL, order PnL, targets, cash), answered from the engine at query time.
//! - [`system`]: K27 PnL, lot and cash queries from kunlun-system for the manager-app, limited
//!   to the fund scope each query carries.
//! - [`views`]: JSON rows of the PnL levels, lots, orders, and marks, shared by the
//!   administration interface, the K27 answers and the end-of-day export.

pub mod admin;
pub mod client;
pub mod system;
pub mod views;
