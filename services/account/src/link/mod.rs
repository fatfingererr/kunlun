//! K4 link between dispatch and account.
//!
//! - Uplink: `redundant_tcp_server` (role `"account "`) commits each message after processing.
//! - Downlink: server push sends `LinkDown` over the latest dispatch connection.

pub mod downlink;
pub mod server;

pub use downlink::Downlink;
pub use server::start_link_server;
