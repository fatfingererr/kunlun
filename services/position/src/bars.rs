//! K23: the 5-minute A-share bars of kunlun-data, for the daily price ranges the drawdown takes
//! its adverse points from ([`crate::engine::drawdown`]).
//!
//! ```text
//! startup, drawdown basis 0 ─► Engine::rebase_plan: symbols and days of the end-of-day history
//!   ─► fetch_ranges: per symbol, cna_bars pages over whole trading days ─► ranges per day
//!   ─► Engine::rebase_drawdown ─► WAL DrawdownRebase (0x0E), basis 1
//! poll list (watch) ─► follow_today: every A-share symbol of the list not read yet on the market's
//!   current trading day ─► cna_bars pages of that day, forming bar included
//!   ─► QuoteUpdate.bars ─► engine quote lane ─► Engine::apply_bars
//!
//! BarClient ─RedundantChannel "position_bars" [0x11][JSON BarsQuery] send_request─► kunlun-data
//!           ◄───────────── JSON BarsPage (commit_with_reply) ─┘
//! ```
//!
//! | Rule | Meaning |
//! |---|---|
//! | Channel | `position_bars` to [`PositionConfig::bars_addr`] (`[bars] data_addr`, by default `[data_export] addr`): one slot unless configured, cumulative acknowledgments, reconnecting on its own |
//! | Range | The bars lying wholly inside whole trading days: from the start of the first day (local midnight for A-shares) to the start of the day after the last, in UTC microseconds; 300 s bars only |
//! | Paging | Keyset paging driven here: the next page starts at the page's `next_cursor_us` while `has_more` is set, at most [`BARS_MAX_LIMIT`] bars a page |
//! | Trading day | A bar belongs to the market's trading date at its start ([`day_bar`]) |
//! | Timeouts | Every page waits at most `[bars] request_timeout_ms` for the link and as long again for its answer |
//! | `unknown_symbol` | The symbol never had a bar: no bars, not a failure |
//! | Failure | Any other result than `ok`, no link in time, no answer in time, a refusal, an answer that does not decode or echoes another `request_id`, a page that does not move the cursor, a bar that is not a price range: the read fails with the reason |
//!
//! The reads never run on the engine task: the startup rebase reads before the engine task starts
//! (while `/ready` still says `recovering`), and the bars of the day are read by a task of their
//! own that hands them to the engine's quote lane. A read of the bars of the day that fails is
//! logged as a warning and not repeated for that symbol and day: its range then holds the bars the
//! subscription pushes from then on.

use std::collections::{BTreeMap, BTreeSet};
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use chrono::{DateTime, NaiveTime, TimeZone, Utc};
use kunlun_common::data_query::{BarsPage, BarsQuery, BarsResult, DataQuery, BARS_MAX_LIMIT};
use kunlun_common::market::{Market, MarketParams, Price};
use kunlun_common::position::SymbolKey;
use kunlun_common::quote::cna::{period_us, CnaBar, CNA_BAR_PERIOD_S, CNA_MARKET};
use kunlun_common::redundant_channel::{run_reconnect_loop, RedundantChannel};
use kunlun_common::transport_tcp::TcpTransport;
use kunlun_common::uds_mux_protocol::{ChannelId, SHARD_ID_NONE};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tracing::{debug, info, warn};

use crate::config::PositionConfig;
use crate::engine::actor::EngineHandle;
use crate::engine::day::{date_key, key_date};
use crate::engine::drawdown::{DayRange, Extremes};
use crate::engine::mark::DayBar;
use crate::engine::rebase::MarketRebase;
use crate::quote::poll_list::PollList;
use crate::quote::QuoteUpdate;

/// Extra time the channel waits for a reply beyond `[bars] request_timeout_ms`.
const REPLY_GRACE: Duration = Duration::from_millis(100);
/// Interval of the checks for the link while waiting for it.
const LINK_POLL: Duration = Duration::from_millis(20);

/// Start of trading day `day` of a market (UTC microseconds): local midnight of `day` for a
/// market whose day starts at midnight, else the day cutoff of the date before; `None` for a day
/// that is not a date or a time zone that does not parse.
pub fn day_start_us(params: &MarketParams, day: u32) -> Option<i64> {
    let date = key_date(day)?;
    let local = if params.day_cutoff == NaiveTime::MIN {
        date.and_time(NaiveTime::MIN)
    } else {
        date.pred_opt()?.and_time(params.day_cutoff)
    };
    let at = params.tz().ok()?.from_local_datetime(&local).earliest()?;
    Some(at.with_timezone(&Utc).timestamp_micros())
}

/// The day after `day` (`YYYYMMDD`).
fn next_day(day: u32) -> Option<u32> {
    key_date(day)?.succ_opt().map(date_key)
}

/// A bar of `sym` as the engine keeps it: its high and low, its end, and the trading day of its
/// start (`period_s` before its end); `None` when a price does not parse or the low is not above
/// zero or is above the high.
pub fn day_bar(sym: &SymbolKey, params: &MarketParams, period_s: u32, b: &CnaBar) -> Option<DayBar> {
    let px = |s: &str| Price::from_str(s).ok();
    let (high, low) = (px(&b.high)?, px(&b.low)?);
    DayRange::new(low, high)?;
    let start = DateTime::<Utc>::from_timestamp_micros(b.bar_end_us.checked_sub(period_us(period_s))?)?;
    let trading_day = date_key(params.trading_date(start).ok()?);
    Some(DayBar {
        sym: sym.clone(),
        trading_day,
        end_us: b.bar_end_us,
        high,
        low,
    })
}

/// The price ranges of `bars` per trading day: per symbol the lowest low and the highest high.
pub fn ranges_of_bars(bars: &[DayBar]) -> BTreeMap<u32, Extremes> {
    let mut out: BTreeMap<u32, Extremes> = BTreeMap::new();
    for b in bars {
        let Some(range) = DayRange::new(b.low, b.high) else {
            continue;
        };
        out.entry(b.trading_day)
            .or_default()
            .entry(b.sym.clone())
            .and_modify(|r| *r = r.union(range))
            .or_insert(range);
    }
    out
}

/// Client of kunlun-data's bar pages.
pub struct BarClient {
    channel: Arc<RedundantChannel<TcpTransport>>,
    addr: String,
    timeout: Duration,
    next_id: AtomicU64,
    params: BTreeMap<Market, MarketParams>,
}

impl std::fmt::Debug for BarClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BarClient")
            .field("addr", &self.addr)
            .field("timeout", &self.timeout)
            .finish_non_exhaustive()
    }
}

impl BarClient {
    /// Open the `position_bars` channel to kunlun-data; the returned tasks are its reconnect loops
    /// (abort them on shutdown). Must run inside a Tokio runtime.
    pub fn start(cfg: &PositionConfig) -> (Arc<Self>, Vec<JoinHandle<()>>) {
        let runtime = cfg.bars_channel().to_runtime(crate::ROLE, SHARD_ID_NONE);
        let slots = runtime.slot_count.max(1);
        let addr = cfg.bars_addr().to_string();
        let channel = RedundantChannel::new(
            ChannelId::new_v4(),
            Arc::new(TcpTransport::new(addr.clone())),
            runtime,
            None,
            None,
        );
        let tasks = (0..slots)
            .map(|i| tokio::spawn(run_reconnect_loop(channel.clone(), i)))
            .collect();
        info!(
            "position.bars: data.link addr=\"{addr}\" slots={slots} timeout.ms={}",
            cfg.bars.request_timeout_ms
        );
        let client = Self {
            channel,
            addr,
            timeout: Duration::from_millis(cfg.bars.request_timeout_ms.max(1)),
            next_id: AtomicU64::new(1),
            params: cfg.all_market_params(),
        };
        (Arc::new(client), tasks)
    }

    /// kunlun-data's address.
    pub fn addr(&self) -> &str {
        &self.addr
    }

    fn params(&self, market: Market) -> MarketParams {
        self.params
            .get(&market)
            .cloned()
            .unwrap_or_else(|| MarketParams::default_for(market))
    }

    /// Wait until a slot of the channel is up, at most the request timeout.
    async fn link(&self) -> Result<(), String> {
        let deadline = Instant::now() + self.timeout;
        while !self.channel.any_slot_up().await {
            if Instant::now() >= deadline {
                return Err(format!(
                    "no link to kunlun-data at {} within {} ms",
                    self.addr,
                    self.timeout.as_millis()
                ));
            }
            tokio::time::sleep(LINK_POLL).await;
        }
        Ok(())
    }

    /// One page of `q`.
    async fn page(&self, q: &BarsQuery) -> Result<BarsPage, String> {
        self.link().await?;
        let payload = DataQuery::CnaBars(q.clone())
            .encode()
            .map_err(|e| format!("cannot encode the query: {e}"))?;
        let reply = self
            .channel
            .send_request(Bytes::from(payload), self.timeout + REPLY_GRACE)
            .await
            .map_err(|e| e.to_string())?;
        let page = BarsPage::decode(&reply).map_err(|e| e.to_string())?;
        if page.request_id != q.request_id {
            return Err(format!(
                "the answer to query {} carries request_id {}",
                q.request_id, page.request_id
            ));
        }
        Ok(page)
    }

    /// The bars of `sym` (an A-share symbol) over the trading days `first_day` to `last_day`,
    /// every page of them, with the bar still forming when `include_forming`; empty for a symbol
    /// kunlun-data never had a bar of.
    pub async fn bars(
        &self,
        sym: &SymbolKey,
        first_day: u32,
        last_day: u32,
        include_forming: bool,
    ) -> Result<Vec<DayBar>, String> {
        if sym.market != Market::CnA {
            return Err(format!("kunlun-data keeps no bars of {}", sym.market));
        }
        let params = self.params(sym.market);
        let range = |d: Option<u32>| d.and_then(|d| day_start_us(&params, d));
        let (Some(from_us), Some(to_us)) = (range(Some(first_day)), range(next_day(last_day))) else {
            return Err(format!("no trading day range for {first_day}..{last_day}"));
        };
        let mut out = Vec::new();
        let mut cursor_us = 0;
        loop {
            let q = BarsQuery {
                request_id: self.next_id.fetch_add(1, Ordering::Relaxed),
                market: CNA_MARKET,
                symbol: sym.symbol.to_string(),
                period_s: CNA_BAR_PERIOD_S,
                from_us,
                to_us,
                cursor_us,
                limit: BARS_MAX_LIMIT,
                include_forming,
            };
            let page = self.page(&q).await?;
            match page.result {
                BarsResult::Ok => {}
                BarsResult::UnknownSymbol => {
                    debug!("position.bars: unknown sym={} detail=\"{}\"", sym.symbol, page.detail);
                    return Ok(out);
                }
                other => {
                    return Err(if page.detail.is_empty() {
                        other.as_str().to_string()
                    } else {
                        format!("{}: {}", other.as_str(), page.detail)
                    });
                }
            }
            for b in &page.bars {
                out.push(day_bar(sym, &params, CNA_BAR_PERIOD_S, b).ok_or_else(|| {
                    format!(
                        "the bar ending at {} has no price range ({}..{})",
                        b.bar_end_us, b.low, b.high
                    )
                })?);
            }
            if !page.has_more {
                return Ok(out);
            }
            if page.next_cursor_us <= cursor_us {
                return Err(format!(
                    "a page with more to come does not move the cursor past {cursor_us}"
                ));
            }
            cursor_us = page.next_cursor_us;
        }
    }
}

/// The price ranges `plan` needs, per trading day: the bars of every symbol of the plan from its
/// first to its last day ([`BarClient::bars`], complete bars only). The first symbol whose bars
/// cannot be read fails the whole read.
pub async fn fetch_ranges(client: &BarClient, plan: &MarketRebase) -> Result<BTreeMap<u32, Extremes>, String> {
    let mut bars = Vec::new();
    for sym in &plan.symbols {
        let got = client
            .bars(sym, plan.first_day, plan.last_day, false)
            .await
            .map_err(|e| format!("bars of {} {}..{}: {e}", sym.symbol, plan.first_day, plan.last_day))?;
        bars.extend(got);
    }
    Ok(ranges_of_bars(&bars))
}

/// Read the bars of the current trading day of every A-share symbol of the poll list published on
/// `list`, now and whenever the list changes, once per symbol and day, and hand them to the
/// engine's quote lane. Ends when the engine is gone.
pub async fn follow_today(client: Arc<BarClient>, engine: EngineHandle, mut list: watch::Receiver<Arc<PollList>>) {
    let sink = engine.quote_sink();
    let mut done: BTreeSet<(SymbolKey, u32)> = BTreeSet::new();
    loop {
        let symbols: Vec<SymbolKey> = list
            .borrow_and_update()
            .entries
            .iter()
            .filter(|e| e.sym.market == Market::CnA)
            .map(|e| e.sym.clone())
            .collect();
        let day = match engine.query(|e| e.ledger().day(Market::CnA)).await {
            Ok(d) => d,
            Err(_) => {
                return;
            }
        };
        if let Some(day) = day {
            done.retain(|(_, d)| *d >= day);
            let todo: Vec<SymbolKey> = symbols
                .into_iter()
                .filter(|s| !done.contains(&(s.clone(), day)))
                .collect();
            let (mut read, mut bars_read, mut failed) = (0, 0, Vec::new());
            for sym in todo {
                done.insert((sym.clone(), day));
                match client.bars(&sym, day, day, true).await {
                    Ok(bars) => {
                        read += 1;
                        bars_read += bars.len();
                        if !bars.is_empty()
                            && sink
                                .send(QuoteUpdate {
                                    bars,
                                    ..QuoteUpdate::default()
                                })
                                .await
                                .is_err()
                        {
                            return;
                        }
                    }
                    Err(e) => failed.push((sym.symbol.to_string(), e)),
                }
            }
            if read > 0 {
                info!("position.bars: today day={day} symbols={read} bars={bars_read}");
            }
            if let Some((_, err)) = failed.first() {
                let names: Vec<&str> = failed.iter().map(|(s, _)| s.as_str()).collect();
                warn!(
                    "position.bars: today.failed day={day} symbols={names:?} err=\"{}\" hint=\"their ranges of the day hold the bars the subscription pushes from now on\"",
                    err.replace('"', "'")
                );
            }
        }
        if list.changed().await.is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cna() -> MarketParams {
        MarketParams::default_for(Market::CnA)
    }

    fn bar(end: i64, low: &str, high: &str) -> CnaBar {
        CnaBar {
            bar_end_us: end,
            open: low.into(),
            high: high.into(),
            low: low.into(),
            close: high.into(),
            volume: 1,
            is_final: true,
            rev: 1,
        }
    }

    /// 2026-11-20 00:00 Shanghai (16:00 UTC the day before).
    const NOV20: i64 = 1_795_104_000_000_000;
    const DAY_US: i64 = 86_400_000_000;

    #[test]
    fn a_trading_day_runs_from_midnight_to_midnight_shanghai() {
        assert_eq!(day_start_us(&cna(), 20261120), Some(NOV20));
        assert_eq!(day_start_us(&cna(), 20261121), Some(NOV20 + DAY_US));
        assert_eq!(next_day(20261130), Some(20261201));
        assert_eq!(day_start_us(&cna(), 20261199), None);
        // FX days start at 17:00 New York of the date before.
        let fx = MarketParams::default_for(Market::Fx);
        let start = day_start_us(&fx, 20261120).unwrap();
        assert_eq!(
            DateTime::<Utc>::from_timestamp_micros(start).unwrap().to_rfc3339(),
            "2026-11-19T22:00:00+00:00"
        );
    }

    #[test]
    fn bars_take_the_day_of_their_start_and_fold_into_ranges() {
        let sym = SymbolKey::new(Market::CnA, "601899");
        let p = cna();
        // 09:35 and 15:00 Shanghai of 11-20.
        let (b935, b1500) = (NOV20 + 34_500_000_000, NOV20 + 54_000_000_000);
        let a = day_bar(&sym, &p, 300, &bar(b935, "22.80", "23.10")).unwrap();
        let b = day_bar(&sym, &p, 300, &bar(b1500, "22.56", "23.91")).unwrap();
        assert_eq!((a.trading_day, b.trading_day, b.end_us), (20261120, 20261120, b1500));
        // A bar ending at midnight belongs to the day it started in.
        assert_eq!(
            day_bar(&sym, &p, 300, &bar(NOV20 + DAY_US, "1", "2"))
                .unwrap()
                .trading_day,
            20261120
        );
        // Not a range, or a price that does not parse: no bar.
        assert!(day_bar(&sym, &p, 300, &bar(b935, "23.20", "23.10")).is_none());
        assert!(day_bar(&sym, &p, 300, &bar(b935, "0", "23.10")).is_none());
        assert!(day_bar(&sym, &p, 300, &bar(b935, "x", "23.10")).is_none());
        let next = day_bar(&sym, &p, 300, &bar(b935 + DAY_US, "24.00", "24.36")).unwrap();
        let r = ranges_of_bars(&[a, b, next]);
        let px = |s: &str| s.parse::<Price>().unwrap();
        assert_eq!(
            r[&20261120][&sym],
            DayRange {
                low: px("22.56"),
                high: px("23.91")
            }
        );
        assert_eq!(
            r[&20261121][&sym],
            DayRange {
                low: px("24.00"),
                high: px("24.36")
            }
        );
        assert_eq!(r.len(), 2);
    }
}
