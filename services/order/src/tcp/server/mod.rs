//! Three layers of intake listening:
//!
//! - [`listener`]: accept loop and backoff.
//! - [`protocol`]: pure first-frame protocol selection.
//! - [`connection`]: envelope and heartbeat sessions.

pub mod connection;
pub mod listener;
pub mod protocol;

pub use connection::ServerContext;
pub use listener::{bind, spawn_accept_loop};
