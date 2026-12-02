//! FX module. FX data would come from MetaTrader 4/5 terminals through a bridge as a stream of
//! bid/ask ticks with bars of several periods, on brokers' symbols and server time; none of that
//! fits the A-share module, so FX is a module of its own behind the same
//! [`crate::core::module::MarketModule`] interface. It has no data source: `[markets.fx]` accepts
//! only `enabled = false`.
