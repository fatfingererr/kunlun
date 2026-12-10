//! What the tools may see: a copy of the account, the watch list, the bars and the character's
//! state made from types that have no field for the account number, its holder's name, a
//! password, a token, an address or a certificate. The window's thread builds it and publishes it;
//! the tools on other threads read the latest one.

use std::collections::BTreeMap;
use std::sync::Arc;

use arc_swap::ArcSwap;
use kunlun_client::{OrdStatus, OrdType, Price, Side};
use kunlun_trading_app::app::TradingApp;
use kunlun_trading_app::model::chart::{bar_day, ChartIndicators};
use kunlun_trading_app::model::timefmt::time_of_day;
use kunlun_trading_app::model::volume_tone::Tone;
use serde::Serialize;

use crate::chan::messages::price_text;
use crate::chan::view::{AccountView, Origin};
use crate::chan::ChanState;

/// Bars a market view carries.
pub const BARS_MAX: usize = 48;
/// Minutes of orders and fills `get_recent_activity` looks back.
pub const ACTIVITY_MINUTES: u64 = 30;
/// Messages the journal carries.
pub const JOURNAL_MAX: usize = 50;

/// One position.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct HoldingToolView {
    /// Six-digit code
    pub symbol: String,
    /// Short name
    pub name: Option<String>,
    /// Shares held
    pub qty: i64,
    /// Shares that may be sold today
    pub sellable_today: i64,
    /// Average cost
    pub avg_cost: Option<String>,
    /// Latest price
    pub last: Option<String>,
    /// Unrealized PnL
    pub unrealized: Option<String>,
    /// A target is set on it, so the program may not trade it
    pub has_target: bool,
}

/// One order.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct OrderToolView {
    /// The server's number of the order
    pub order_id: Option<u64>,
    /// Six-digit code
    pub symbol: String,
    /// `buy` or `sell`
    pub side: String,
    /// `limit`, `market` or other
    pub kind: String,
    /// Limit price
    pub price: Option<String>,
    /// Shares ordered
    pub qty: u64,
    /// Shares filled
    pub filled: u64,
    /// Shares left
    pub leaves: u64,
    /// Average fill price
    pub avg_px: Option<String>,
    /// Where it stands
    pub status: String,
    /// `chan`, `player` or `other`
    pub origin: String,
    /// Held for the next session by the middle office
    pub queued: bool,
    /// When a queued order is sent
    pub release_at: Option<String>,
    /// Why it was rejected
    pub reject: Option<String>,
}

/// The account.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct AccountToolView {
    /// Net value
    pub equity: Option<String>,
    /// Cash
    pub cash: Option<String>,
    /// Today's PnL
    pub day_pnl: Option<String>,
    /// Positions
    pub holdings: Vec<HoldingToolView>,
    /// Orders of the day and the ones still working
    pub orders: Vec<OrderToolView>,
    /// A line on what is not shown
    pub fx_note: Option<String>,
}

/// A symbol on the watch list.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct WatchToolItem {
    /// Six-digit code
    pub symbol: String,
    /// Short name
    pub name: Option<String>,
    /// `player` or `chan`
    pub added_by: String,
    /// Why
    pub reason: Option<String>,
}

/// One 5-minute bar.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct BarToolView {
    /// End of the bar, Shanghai time
    pub end: String,
    /// Open
    pub o: String,
    /// High
    pub h: String,
    /// Low
    pub l: String,
    /// Close
    pub c: String,
    /// Shares
    pub v: u64,
    /// The bar is complete
    #[serde(rename = "final")]
    pub is_final: bool,
}

/// One volume-profile segment.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct SegmentToolView {
    /// Point of control
    pub poc: String,
    /// Value-area high
    pub vah: String,
    /// Value-area low
    pub val: String,
    /// Shares in the segment
    pub volume: u64,
}

/// The volume profile.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct VpToolView {
    /// The last completed segments, oldest first
    pub segments: Vec<SegmentToolView>,
    /// The segment still forming
    pub developing: Option<SegmentToolView>,
    /// The volume tone of the last three complete bars: `heavy`, `normal` or `light`
    pub tones: Vec<String>,
}

/// A symbol's market.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct MarketToolView {
    /// Six-digit code
    pub symbol: String,
    /// Short name
    pub name: Option<String>,
    /// Latest price
    pub last: Option<String>,
    /// Previous close
    pub prev_close: Option<String>,
    /// Change since the previous close in percent
    pub change_pct: Option<f64>,
    /// Open of the day
    pub open: Option<String>,
    /// High of the day
    pub high: Option<String>,
    /// Low of the day
    pub low: Option<String>,
    /// Shares of the day
    pub volume: u64,
    /// The newest bars, oldest first
    pub bars: Vec<BarToolView>,
    /// The volume profile
    pub vp: VpToolView,
}

/// The character's state the tools may tell. Fatigue is hidden.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct StateToolView {
    /// How far the player's word counts, 0–100
    pub trust: u32,
    /// How sure she is of herself, 0–100
    pub confidence: u32,
    /// How steady she is, 0–100
    pub calm: u32,
    /// The face she shows
    pub emotion: String,
    /// Profitable exits in a row
    pub win_streak: u32,
    /// Exits at a loss in a row
    pub loss_streak: u32,
}

/// An order or a fill of the last minutes.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ActivityToolItem {
    /// When it last changed, Shanghai time
    pub time: String,
    /// The order
    pub order: OrderToolView,
}

/// A message of the feed.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct JournalToolItem {
    /// When, Shanghai time
    pub time: String,
    /// Who said it
    pub who: String,
    /// What
    pub text: String,
}

/// Everything the tools read.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ToolSnapshot {
    /// Counts the snapshots made
    pub seq: u64,
    /// When it was made (unix microseconds)
    pub now_us: u64,
    /// The account
    pub account: AccountToolView,
    /// The watch list
    pub watch: Vec<WatchToolItem>,
    /// The market of each symbol on the attention list
    pub market: BTreeMap<String, MarketToolView>,
    /// The character's state
    pub state: StateToolView,
    /// Orders of the last [`ACTIVITY_MINUTES`] minutes, of all origins
    pub activity: Vec<ActivityToolItem>,
    /// The latest messages
    pub journal: Vec<JournalToolItem>,
    /// The rules that hold on the last completed bar of the symbols on the attention list, one line
    /// each
    pub signals: Vec<String>,
}

/// The place the window's thread puts the latest snapshot and the tools take it from.
#[derive(Clone)]
pub struct SnapshotHub {
    cell: Arc<ArcSwap<ToolSnapshot>>,
}

impl Default for SnapshotHub {
    fn default() -> Self {
        SnapshotHub {
            cell: Arc::new(ArcSwap::from_pointee(ToolSnapshot::default())),
        }
    }
}

impl SnapshotHub {
    /// Makes `snapshot` the latest.
    pub fn publish(&self, snapshot: ToolSnapshot) {
        self.cell.store(Arc::new(snapshot));
    }

    /// The latest snapshot.
    pub fn load(&self) -> Arc<ToolSnapshot> {
        self.cell.load_full()
    }
}

fn side_name(s: Side) -> &'static str {
    match s {
        Side::Buy => "buy",
        _ => "sell",
    }
}

fn kind_name(t: Option<OrdType>) -> String {
    match t {
        Some(OrdType::Limit) => "limit".to_string(),
        Some(OrdType::Market) => "market".to_string(),
        None => "unknown".to_string(),
    }
}

fn origin_name(o: Origin) -> &'static str {
    match o {
        Origin::Chan => "chan",
        Origin::Player => "player",
        Origin::Other => "other",
    }
}

fn status_name(s: OrdStatus) -> String {
    format!("{s:?}").to_ascii_lowercase()
}

/// The orders of `view` as the tools show them.
pub fn order_view(o: &crate::chan::view::OrderView, tz: &str) -> OrderToolView {
    OrderToolView {
        order_id: o.order_id,
        symbol: o.symbol.clone(),
        side: side_name(o.side).to_string(),
        kind: kind_name(o.ord_type),
        price: o.price.map(price_text),
        qty: o.qty,
        filled: o.cum_qty,
        leaves: o.leaves_qty,
        avg_px: o.avg_px.map(price_text),
        status: status_name(o.status),
        origin: origin_name(o.origin).to_string(),
        queued: o.queued,
        release_at: o.release_at_us.map(|us| time_of_day(us, tz)),
        reject: o.reject.clone(),
    }
}

/// The account of `view` as the tools show it.
pub fn account_view(view: &AccountView, tz: &str) -> AccountToolView {
    AccountToolView {
        equity: view.equity.map(|a| a.to_string()),
        cash: view.cash.map(|a| a.to_string()),
        day_pnl: view.day_pnl.map(|a| a.to_string()),
        holdings: view
            .holdings
            .iter()
            .map(|h| HoldingToolView {
                symbol: h.symbol.clone(),
                name: h.name.clone(),
                qty: h.qty,
                sellable_today: h.sellable_today,
                avg_cost: h.avg_cost.map(price_text),
                last: h.last.map(price_text),
                unrealized: h.unrealized.map(|a| a.to_string()),
                has_target: h.has_target,
            })
            .collect(),
        orders: view.orders.iter().map(|o| order_view(o, tz)).collect(),
        fx_note: view
            .has_fx
            .then(|| "账户另有其他市场或其他类别的仓位与委托，这里不显示".to_string()),
    }
}

fn tone_name(t: Tone) -> &'static str {
    match t {
        Tone::Heavy => "heavy",
        Tone::Light => "light",
        Tone::Normal => "normal",
    }
}

fn level(ticks: i64, scale: u8) -> String {
    Price::new(ticks, scale).map_or_else(|| ticks.to_string(), price_text)
}

fn segment_view(s: &kunlun_trading_app::model::volume_profile::Segment, scale: u8) -> Option<SegmentToolView> {
    let rows = s.rows.as_ref()?;
    let (poc, vah, val) = rows.levels_ticks();
    Some(SegmentToolView {
        poc: level(poc, scale),
        vah: level(vah, scale),
        val: level(val, scale),
        volume: rows.volume,
    })
}

/// The market of one symbol from its bars. `bars` end in ascending time; `prev_close` is the close
/// before the first bar of the day.
pub fn market_view(
    symbol: &str,
    name: Option<&str>,
    bars: &[kunlun_client::BarItem],
    prev_close: Option<Price>,
    indicators: Option<&ChartIndicators>,
    tz: &str,
) -> MarketToolView {
    let last_bar = bars.last();
    let day = last_bar.map(|b| bar_day(b.bar_end_us));
    let today: Vec<&kunlun_client::BarItem> = bars.iter().filter(|b| Some(bar_day(b.bar_end_us)) == day).collect();
    let prev = today
        .first()
        .and_then(|first| {
            bars.iter()
                .rev()
                .find(|b| b.bar_end_us < first.bar_end_us)
                .map(|b| b.close)
        })
        .or(prev_close);
    let last = last_bar.map(|b| b.close);
    let change_pct = match (last, prev) {
        (Some(l), Some(p)) if p.mantissa != 0 => {
            let scale = l.scale.max(p.scale);
            let up = |x: Price| i128::from(x.mantissa) * 10i128.pow(u32::from(scale - x.scale));
            let (lv, pv) = (up(l), up(p));
            Some(((lv - pv) as f64 / pv as f64 * 10_000.0).round() / 100.0)
        }
        _ => None,
    };
    let high = today.iter().map(|b| b.high).max_by(|a, b| price_cmp(*a, *b));
    let low = today.iter().map(|b| b.low).min_by(|a, b| price_cmp(*a, *b));
    let tail = &bars[bars.len().saturating_sub(BARS_MAX)..];
    let vp = indicators.map_or_else(VpToolView::default, |ind| {
        let mut segments: Vec<SegmentToolView> = ind
            .profiles
            .segments
            .iter()
            .filter_map(|s| segment_view(s, ind.scale))
            .collect();
        let keep = segments.len().saturating_sub(3);
        segments.drain(..keep);
        let tones = ind
            .tones
            .iter()
            .flatten()
            .rev()
            .take(3)
            .map(|t| tone_name(*t).to_string())
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        VpToolView {
            segments,
            developing: ind
                .profiles
                .developing
                .as_ref()
                .and_then(|s| segment_view(s, ind.scale)),
            tones,
        }
    });
    MarketToolView {
        symbol: symbol.to_string(),
        name: name.map(str::to_string),
        last: last.map(price_text),
        prev_close: prev.map(price_text),
        change_pct,
        open: today.first().map(|b| price_text(b.open)),
        high: high.map(price_text),
        low: low.map(price_text),
        volume: today.iter().map(|b| b.volume).sum(),
        bars: tail
            .iter()
            .map(|b| BarToolView {
                end: u64::try_from(b.bar_end_us)
                    .map(|us| time_of_day(us, tz))
                    .unwrap_or_default()
                    .get(..5)
                    .unwrap_or_default()
                    .to_string(),
                o: price_text(b.open),
                h: price_text(b.high),
                l: price_text(b.low),
                c: price_text(b.close),
                v: b.volume,
                is_final: b.is_final,
            })
            .collect(),
        vp,
    }
}

fn price_cmp(a: Price, b: Price) -> std::cmp::Ordering {
    let scale = a.scale.max(b.scale);
    let up = |x: Price| i128::from(x.mantissa) * 10i128.pow(u32::from(scale - x.scale));
    up(a).cmp(&up(b))
}

/// What a market view was made from, so that it is made again only when that changed.
type MarketKey = (usize, i64, bool, i64, u8);

/// Builds snapshots and keeps the market views between builds.
#[derive(Default)]
pub struct SnapshotBuilder {
    seq: u64,
    markets: BTreeMap<String, (MarketKey, MarketToolView)>,
}

impl SnapshotBuilder {
    /// The snapshot of the account and the watch list at `now_us`. `emotion` is the face she shows.
    pub fn build(&mut self, app: &TradingApp, chan: &ChanState, emotion: &str, now_us: u64) -> ToolSnapshot {
        self.seq += 1;
        let tz = app.cfg.tz.as_str();
        let account = chan.view.as_ref().map(|v| account_view(v, tz)).unwrap_or_default();
        let attention = chan.attention();
        let names = |symbol: &str| app.instruments.name(symbol).map(str::to_string);
        let watch = chan
            .watchlist
            .items()
            .iter()
            .map(|w| WatchToolItem {
                symbol: w.symbol.clone(),
                name: names(&w.symbol),
                added_by: match w.by {
                    crate::chan::watchlist::AddedBy::Player => "player".to_string(),
                    crate::chan::watchlist::AddedBy::Chan => "chan".to_string(),
                },
                reason: w.reason.clone(),
            })
            .collect();
        let mut market = BTreeMap::new();
        for item in &attention {
            let Some(state) = chan.feed.bars_of(&item.symbol) else {
                continue;
            };
            let last = state.bars.last();
            let key: MarketKey = (
                state.bars.len(),
                last.map_or(0, |b| b.bar_end_us),
                last.is_some_and(|b| b.is_final),
                last.map_or(0, |b| b.close.mantissa),
                last.map_or(0, |b| b.close.scale),
            );
            let cached = self
                .markets
                .get(&item.symbol)
                .filter(|(k, _)| *k == key)
                .map(|(_, v)| v.clone());
            let view = cached.unwrap_or_else(|| {
                let ind = ChartIndicators::of(&state.bars, &app.chart_view.vp, &app.chart_view.tone);
                let v = market_view(
                    &item.symbol,
                    app.instruments.name(&item.symbol),
                    &state.bars,
                    state.prev_close,
                    ind.as_ref(),
                    tz,
                );
                self.markets.insert(item.symbol.clone(), (key, v.clone()));
                v
            });
            market.insert(item.symbol.clone(), view);
        }
        self.markets.retain(|s, _| market.contains_key(s));
        let p = &chan.params;
        let state = StateToolView {
            trust: p.trust.round().clamp(0.0, 100.0) as u32,
            confidence: p.confidence.round().clamp(0.0, 100.0) as u32,
            calm: p.calm.round().clamp(0.0, 100.0) as u32,
            emotion: emotion.to_string(),
            win_streak: p.win_streak,
            loss_streak: p.loss_streak,
        };
        let activity = chan
            .view
            .as_ref()
            .map(|v| {
                v.recent_orders(ACTIVITY_MINUTES * 60_000_000)
                    .map(|o| ActivityToolItem {
                        time: time_of_day(o.updated_us, tz),
                        order: order_view(o, tz),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let messages: Vec<&crate::chan::messages::Message> = chan.messages.visible().collect();
        let journal = messages[messages.len().saturating_sub(JOURNAL_MAX)..]
            .iter()
            .map(|m| JournalToolItem {
                time: time_of_day(m.ts_us, tz),
                who: m.speaker.label().to_string(),
                text: m.text.clone(),
            })
            .collect();
        ToolSnapshot {
            seq: self.seq,
            now_us,
            account,
            watch,
            market,
            state,
            activity,
            journal,
            signals: chan.turns.signal_lines(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kunlun_client::BarItem;

    fn bar(end_us: i64, o: i64, h: i64, l: i64, c: i64, v: u64, fin: bool) -> BarItem {
        let p = |m| Price::new(m, 2).unwrap();
        BarItem {
            bar_end_us: end_us,
            open: p(o),
            high: p(h),
            low: p(l),
            close: p(c),
            volume: v,
            is_final: fin,
        }
    }

    #[test]
    fn the_market_view_takes_the_day_from_the_bars_and_the_previous_close_from_the_bar_before() {
        // A day's 09:35 and 09:40 Shanghai bars (01:35 and 01:40 UTC), after one bar of the day before.
        let utc = |h: u32, m: u32, d: u32| {
            chrono::NaiveDate::from_ymd_opt(2026, 12, d)
                .unwrap()
                .and_hms_opt(h, m, 0)
                .unwrap()
                .and_utc()
                .timestamp_micros()
        };
        let bars = vec![
            bar(utc(7, 0, 4), 1000, 1010, 990, 1000, 500, true),
            bar(utc(1, 35, 7), 1010, 1030, 1005, 1020, 300, true),
            bar(utc(1, 40, 7), 1020, 1025, 1000, 1015, 200, false),
        ];
        let v = market_view("600519", Some("测试"), &bars, None, None, "Asia/Shanghai");
        assert_eq!(v.prev_close.as_deref(), Some("10.00"));
        assert_eq!(v.last.as_deref(), Some("10.15"));
        assert_eq!(v.open.as_deref(), Some("10.10"));
        assert_eq!(v.high.as_deref(), Some("10.30"));
        assert_eq!(v.low.as_deref(), Some("10.00"));
        assert_eq!(v.volume, 500);
        assert_eq!(v.change_pct, Some(1.5));
        assert_eq!(v.bars.len(), 3);
        assert_eq!(v.bars[1].end, "09:35");
        assert!(!v.bars[2].is_final);
        // Only one day of bars: the previous close the chart knows.
        let one = &bars[1..];
        let v = market_view("600519", None, one, Price::new(995, 2), None, "Asia/Shanghai");
        assert_eq!(v.prev_close.as_deref(), Some("9.95"));
        // No bars: nothing is made up.
        let v = market_view("600519", None, &[], None, None, "Asia/Shanghai");
        assert_eq!((v.last, v.change_pct, v.volume), (None, None, 0));
    }

    #[test]
    fn the_hub_hands_out_the_latest_snapshot() {
        let hub = SnapshotHub::default();
        assert_eq!(hub.load().seq, 0);
        hub.publish(ToolSnapshot {
            seq: 7,
            ..ToolSnapshot::default()
        });
        assert_eq!(hub.load().seq, 7);
    }

    #[test]
    fn the_snapshot_types_have_no_field_for_what_the_filter_hides() {
        let json = serde_json::to_string(&ToolSnapshot::default()).unwrap().to_lowercase();
        for word in [
            "account_id",
            "password",
            "token",
            "address",
            "cert",
            "gateway",
            "holder",
            "login",
        ] {
            assert!(!json.contains(word), "{word}");
        }
    }
}
