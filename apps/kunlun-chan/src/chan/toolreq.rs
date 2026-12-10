//! What the tools ask of the window's thread: the instrument master, and the bars of a symbol that is
//! not on the attention list. Such a symbol is looked at for a few minutes (at most
//! [`TEMP_MAX`] at once, the oldest let go first) so that its bars are read like the others. The
//! drawing tools are carried out here too, on the drawings the window owns, and what she changed is
//! put in the messages and the journal.

use std::collections::VecDeque;
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError};

use kunlun_trading_app::app::TradingApp;
use kunlun_trading_app::model::chart::{cna_today, ChartIndicators};
use kunlun_trading_app::model::instruments::InstrumentBook;
use kunlun_trading_app::model::positions::shanghai_day;
use serde_json::Value;

use super::clock::hhmm;
use super::drawing_tools::{self, Env};
use super::journal;
use super::messages::{Message, Speaker};
use super::ChanState;
use crate::brain::snapshot::{market_view, MarketToolView};
use crate::brain::tools::{InstrumentHit, ToolError, ToolRequest, SEARCH_MAX};

/// Symbols looked at for the tools at once.
pub const TEMP_MAX: usize = 8;
/// How long a symbol is looked at after it was asked for, in microseconds.
pub const TEMP_KEEP_US: u64 = 300_000_000;
/// How long a request waits for the first bars, in microseconds.
pub const WAIT_US: u64 = 14_000_000;

struct Pending {
    symbol: String,
    reply: SyncSender<Result<MarketToolView, String>>,
    since_us: u64,
}

/// Answers the requests of the tools.
#[derive(Default)]
pub struct ToolServer {
    pending: Vec<Pending>,
    temp: VecDeque<(String, u64)>,
}

/// The instruments the master finds for `keyword`, at most [`SEARCH_MAX`].
pub fn answer_search(book: &InstrumentBook, keyword: &str) -> Vec<InstrumentHit> {
    book.search(keyword)
        .into_iter()
        .take(SEARCH_MAX)
        .map(|i| InstrumentHit {
            symbol: i.symbol.clone(),
            name: i.name.clone(),
        })
        .collect()
}

/// Carries out the drawing tool `tool` for her on the account's drawings: the answer is what the
/// model reads, and each change she made is a message of hers and a line of the day's journal.
pub fn answer_drawings(
    tool: &str,
    args: &Value,
    app: &TradingApp,
    chan: &mut ChanState,
    now_us: u64,
) -> Result<Value, ToolError> {
    let stock_name = |symbol: &str| app.instruments.name(symbol).map(str::to_string);
    let known = |symbol: &str| app.instruments.set().is_none() || app.instruments.get(symbol).is_some();
    let env = Env {
        axis: app.chart_axis(),
        today: cna_today(now_us),
        stock_name: &stock_name,
        known: &known,
    };
    let done = drawing_tools::run(tool, args, &mut chan.drawings, &env, now_us);
    for told in done.told {
        let mut message = Message::new(now_us, Speaker::Chan, told.text.clone());
        message.symbol = Some(told.symbol);
        chan.messages.push(message);
        let day = shanghai_day(now_us);
        if let (Some(ws), Some(day)) = (chan.workspace.as_ref(), day) {
            if let Err(e) = journal::append(ws, day, &journal::line(&hhmm(now_us), &told.text)) {
                tracing::warn!("chan.drawings: journal.failed err=\"{e}\"");
            }
        }
    }
    done.result
}

impl ToolServer {
    /// Forgets everything (another account logged in).
    pub fn clear(&mut self) {
        for p in self.pending.drain(..) {
            let _ = p.reply.send(Err("账户已切换".to_string()));
        }
        self.temp.clear();
    }

    /// The symbols looked at for the tools.
    pub fn symbols(&self) -> Vec<String> {
        self.temp.iter().map(|(s, _)| s.clone()).collect()
    }

    /// Takes the requests that came, answers those that can be answered and lets old symbols go.
    pub fn serve(&mut self, rx: &Receiver<ToolRequest>, app: &TradingApp, chan: &mut ChanState, now_us: u64) {
        loop {
            match rx.try_recv() {
                Ok(ToolRequest::Search { keyword, reply }) => {
                    let _ = reply.send(answer_search(&app.instruments, &keyword));
                }
                Ok(ToolRequest::Drawings { tool, args, reply }) => {
                    let _ = reply.send(answer_drawings(&tool, &args, app, chan, now_us));
                }
                Ok(ToolRequest::Bars { symbol, reply }) => {
                    if app.instruments.set().is_some() && app.instruments.get(&symbol).is_none() {
                        let _ = reply.send(Err("没有这个代码".to_string()));
                        continue;
                    }
                    self.touch(&symbol, now_us);
                    self.pending.push(Pending {
                        symbol,
                        reply,
                        since_us: now_us,
                    });
                }
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
            }
        }
        let tz = app.cfg.tz.clone();
        self.pending.retain(|p| {
            let ready = chan.feed.bars_of(&p.symbol).filter(|s| !s.bars.is_empty());
            if let Some(state) = ready {
                let ind = ChartIndicators::of(&state.bars, &app.chart_view.vp, &app.chart_view.tone);
                let view = market_view(
                    &p.symbol,
                    app.instruments.name(&p.symbol),
                    &state.bars,
                    state.prev_close,
                    ind.as_ref(),
                    &tz,
                );
                let _ = p.reply.send(Ok(view));
                false
            } else if now_us.saturating_sub(p.since_us) > WAIT_US {
                let _ = p.reply.send(Err("读取逾时".to_string()));
                false
            } else {
                true
            }
        });
        self.temp.retain(|(_, at)| now_us.saturating_sub(*at) < TEMP_KEEP_US);
    }

    fn touch(&mut self, symbol: &str, now_us: u64) {
        self.temp.retain(|(s, _)| s != symbol);
        self.temp.push_back((symbol.to_string(), now_us));
        while self.temp.len() > TEMP_MAX {
            self.temp.pop_front();
        }
    }

    /// Whether a request still waits for bars.
    pub fn waiting(&self) -> bool {
        !self.pending.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kunlun_client::{InstrumentItem, InstrumentSet, Market};

    fn item(symbol: &str, name: &str) -> InstrumentItem {
        InstrumentItem {
            symbol: symbol.into(),
            exchange: 1,
            board: 1,
            status: 1,
            flags: kunlun_client::Flags::NONE,
            limit_source: 0,
            limit_pct: 10,
            name: name.into(),
            prev_close_m: Some(170_000),
            limit_up_m: None,
            limit_down_m: None,
            min_qty: 100,
            qty_step: 100,
            list_date: 20_010_827,
            industry: None,
        }
    }

    #[test]
    fn search_instruments_finds_by_code_and_name_and_caps_at_ten() {
        let mut items = vec![
            item("600519", "贵州茅台"),
            item("600036", "招商银行"),
            item("000001", "平安银行"),
        ];
        for i in 0..14 {
            items.push(item(&format!("601{i:03}"), &format!("中国银行{i}")));
        }
        let book = InstrumentBook::from_saved(InstrumentSet::from_items(Market::CnA, 20261207, 1, items), 1);
        let by_code = answer_search(&book, "6005");
        assert_eq!(by_code.len(), 1);
        assert_eq!(
            by_code[0],
            InstrumentHit {
                symbol: "600519".into(),
                name: "贵州茅台".into()
            }
        );
        let by_name = answer_search(&book, "茅台");
        assert_eq!(by_name[0].symbol, "600519");
        assert_eq!(answer_search(&book, "银行").len(), SEARCH_MAX);
        assert!(answer_search(&book, "").is_empty());
        assert!(answer_search(&book, "没有这个").is_empty());
        assert!(answer_search(&InstrumentBook::default(), "6005").is_empty());
    }

    #[test]
    fn at_most_eight_symbols_are_looked_at_and_the_oldest_goes_first() {
        let mut s = ToolServer::default();
        for i in 0..10u64 {
            s.touch(&format!("60000{i}"), i);
        }
        let symbols = s.symbols();
        assert_eq!(symbols.len(), TEMP_MAX);
        assert_eq!(symbols[0], "600002");
        // Asked again, a symbol moves to the end instead of being listed twice.
        s.touch("600002", 20);
        assert_eq!(s.symbols().last().unwrap(), "600002");
        assert_eq!(s.symbols().len(), TEMP_MAX);
    }
}
