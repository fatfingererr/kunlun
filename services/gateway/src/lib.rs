//! `kunlun-gateway`: entry point for Internet clients.
//!
//! ```text
//! Client --TLS :8888 (and each [gateway] backup_ports, serving the same)--> gateway --one TCP connection per client--> dispatch relay :8080.
//! Gateway checks the blocklist and global/per-IP connection limits, terminates TLS, requires
//! a bounded Login first frame before the handshake deadline, writes a RelayHeader with client
//! IP, port, and accept time plus Login, and relays bidirectionally. The uplink enforces frame
//! length and rejects repeated Login frames.
//!
//! With [market] enabled the gateway also serves market data (K22 to kunlun-quote :9130):
//! Client --0x20/0x21 subscribe, unsubscribe--> gateway (answered here, never relayed)
//! kunlun-quote --bars and notices--> MarketHub --0xA0 answers, 0xA1 values, 0xA3 notices--> Client
//!
//! With [bars] enabled it also serves bar pages (K23 to kunlun-data :9110):
//! Client --0x22 one page--> gateway --[0x11] query--> kunlun-data --page--> gateway --0xA2--> Client
//!
//! With [instruments] enabled it also serves instrument master pages (K23, the same kunlun-data),
//! and with [market] on it tells every logged-in connection about a new version (0xA3 kind 6):
//! Client --0x23 one page--> gateway --[0x11] query--> kunlun-data --page--> gateway --0xA4--> Client
//! kunlun-quote --instruments event--> MarketHub --0xA3 InstrumentsUpdated--> every logged-in Client
//!
//! With [fills] enabled it also serves the fill history of the logged-in account (K23, the same
//! kunlun-data; a request for another account is rejected with 2206):
//! Client --0x24 one page--> gateway --[0x11] query--> kunlun-data --page--> gateway --0xA5--> Client
//!
//! With [manager] enabled a connection whose first frame is 0x02 ManagerLogin goes to kunlun-system:
//! manager-app --TLS :8888--> gateway --RelayHeader + 0x02, then bytes both ways--> kunlun-system K24 :7778
//!
//! With [client_update] enabled a connection whose first frame is 0x03 UpdateHello goes to kunlun-system:
//! trading-app --TLS :8888--> gateway --RelayHeader + 0x03, then bytes both ways--> kunlun-system K29 :7780
//! ```
//!
//! Gateway does not verify credentials or parse orders. Dispatch handles login and account
//! ownership; the gateway only reads dispatch's login answer to know whether a connection may
//! subscribe or ask for bars, instrument and fill pages. With `[market]`, `[bars]`, `[instruments]` and `[fills]` off
//! the downlink copies bytes unchanged and the gateway keeps no state beyond its counters; with
//! `[market]` on it holds every connection's subscriptions in memory (nothing is stored on disk);
//! with any of them on it writes whole frames downstream, dispatch's first. Bar, instrument and
//! fill pages keep no state between requests.
//!
//! | Module | Purpose |
//! |---|---|
//! | [`config`] | `gateway.toml` |
//! | [`server`] | Shared state, lifecycle, accept loop, connection handling, and first-frame validation |
//! | [`relay`] | Bidirectional relay after login; the market-enabled relay merges the gateway's own frames into the downlink; the manager and update relays to kunlun-system |
//! | [`session`] | The gateway's own context of one connection: login state, request limits, its outbox |
//! | [`market`] | `MarketHub` (connections × symbols, reference counts, latest values, fan-out) and K22 |
//! | [`bars`] | Bar pages: K23 to kunlun-data, one page per request, results and limits |
//! | [`instruments`] | Instrument master pages: K23 to kunlun-data, one page per request, results and limits |
//! | [`fills`] | Fill history pages of the logged-in account: K23 to kunlun-data, one page per request, results and limits |
//! | [`router`] | Dispatch routing, currently to one dispatch service |
//! | [`guard`] | Connection protection |
//! | [`tls`] | TLS certificate loading and development self-signed certificates |
//! | [`relay_header`] | Relay header shared with dispatch through `kunlun_common::wire::relay` |

pub mod bars;
pub mod config;
pub mod fills;
pub mod guard;
pub mod instruments;
pub mod market;
pub mod relay;
pub use kunlun_common::wire::relay as relay_header;
pub mod router;
pub mod server;
pub mod session;
pub mod tls;

/// Envelope client role of the gateway's internal channels (8 bytes).
pub const ROLE: &str = "gateway ";
