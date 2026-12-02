//! Kunlun order service.
//!
//! ```text
//! Account -> K5 envelope -> intake (TCP server and handlers) -> deduplication by order_id,
//! market routing, and precheck -> write-ahead journal -> TradingEngine (one actor each for
//! sim-fx and sim-cna) -> EngineOutput -> report pipeline. The pipeline allocates report_id,
//! ExecID, and 34, journals and group-commits the result, then sends a K6a envelope
//! (`[0x01][FIX 4.4]`) to reply. System sends K8 Ver=6 heartbeats on the same port; order
//! responds Alive or Stop during a configured trading halt.
//! ```
//!
//! At startup, today's journal rebuilds the order index and engine order books, restores ExecID
//! and sequence 34 for each (49,56), and resends reports not acknowledged by reply with `43=Y`.
//!
//! With `[engine.cna] fill_mode = "quote_bar"`, A-share orders rest until complete 5-minute bars
//! of the quote service reach them: [`quote_link`] (K19) subscribes the symbols with resting
//! orders and feeds the pushed bars and session notices into the engine. With `[calendar] source
//! = "quote"` it also keeps the engine's holidays equal to the quote service's trading calendar.
//!
//! | Module | Purpose |
//! |---|---|
//! | [`app`] | Staged startup and shutdown |
//! | [`config`] | `order.toml` |
//! | [`handlers`], [`tcp`] | K5 intake and K8 heartbeats |
//! | [`router`] | Symbol to market and engine |
//! | [`journal`], [`order_index`] | Write-ahead journal and order state |
//! | [`report`] | Report pipeline and K6a |
//! | [`quote_link`] | K19: subscription at the quote service for bar-driven A-share matching and its trading calendar |
//! | [`heartbeat`], [`fault_inject`] | Ver=6 heartbeats and trading halts; fault injection |

pub mod app;
pub mod config;
pub mod fault_inject;
pub mod handlers;
pub mod heartbeat;
pub mod journal;
pub mod order_index;
pub mod quote_link;
pub mod report;
pub mod router;
pub mod tcp;

/// Service name, also used as the executable name.
pub const SERVICE_NAME: &str = "kunlun-order";
