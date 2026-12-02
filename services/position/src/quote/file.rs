//! [`FileQuoteSource`]: quotes read from a file, for development and tests.
//!
//! The file is read again whenever its modification time or size changes. A missing or invalid
//! file makes every fetch fail, which is how a quote outage is simulated; the symbols the file
//! does not list are answered as unknown.
//!
//! ```toml
//! [[quote]]
//! market = "cna"
//! symbol = "600519"
//! last = "1710.00"            # optional, like bid, ask, prev_close, and close
//! bid = "1709.99"
//! ask = "1710.01"
//! prev_close = "1700.00"
//! close = "1712.00"           # official close of trading_day, once the market closed
//! status = "normal"           # optional: normal (default), halted, no_trade, stale, unknown
//! trading_day = 20261030      # optional: the market's trading day at the time of the fetch
//! ts_us = 1793334000000000    # optional: the file's modification time
//! ```

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::SystemTime;

use async_trait::async_trait;
use kunlun_common::market::{Market, MarketParams};
use kunlun_common::position::SymbolKey;
use kunlun_common::quote::{quote_price, QuoteResponse, QuoteSnapshot, QuoteStatus, QuoteSymbol};
use serde::Deserialize;

use super::{QuoteError, QuoteSource};
use crate::engine::actor::Clock;
use crate::engine::day::date_key;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct QuotesFile {
    #[serde(default)]
    quote: Vec<FileQuote>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileQuote {
    market: Market,
    symbol: String,
    #[serde(default)]
    last: Option<String>,
    #[serde(default)]
    bid: Option<String>,
    #[serde(default)]
    ask: Option<String>,
    #[serde(default)]
    prev_close: Option<String>,
    #[serde(default)]
    close: Option<String>,
    #[serde(default)]
    status: QuoteStatus,
    #[serde(default)]
    trading_day: Option<u32>,
    #[serde(default)]
    ts_us: Option<i64>,
}

/// File content as last read: the quotes, or why the file is unusable.
struct Loaded {
    stamp: (SystemTime, u64),
    quotes: Result<BTreeMap<SymbolKey, FileQuote>, String>,
}

/// Quotes from a file.
pub struct FileQuoteSource {
    path: PathBuf,
    markets: BTreeMap<Market, MarketParams>,
    clock: Clock,
    loaded: Mutex<Option<Loaded>>,
}

fn micros(t: SystemTime) -> i64 {
    t.duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_micros()).unwrap_or(i64::MAX))
}

fn parse(text: &str, path: &std::path::Path) -> Result<BTreeMap<SymbolKey, FileQuote>, String> {
    let file: QuotesFile = kunlun_common::config::parse_toml(text).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut out = BTreeMap::new();
    for q in file.quote {
        QuoteSymbol {
            market: q.market.as_u8(),
            symbol: q.symbol.clone(),
        }
        .validate()
        .map_err(|e| format!("{}: quote {:?}: {e}", path.display(), q.symbol))?;
        for (field, v) in [
            ("last", &q.last),
            ("bid", &q.bid),
            ("ask", &q.ask),
            ("prev_close", &q.prev_close),
            ("close", &q.close),
        ] {
            if let Some(s) = v {
                if quote_price(s).is_none() {
                    return Err(format!(
                        "{}: quote {} {field} {s:?} is not a positive decimal price",
                        path.display(),
                        q.symbol
                    ));
                }
            }
        }
        out.insert(SymbolKey::new(q.market, &q.symbol), q);
    }
    Ok(out)
}

impl FileQuoteSource {
    /// Source reading `path`; trading days follow `markets` at the time of `clock`.
    pub fn new(path: PathBuf, markets: BTreeMap<Market, MarketParams>, clock: Clock) -> Self {
        Self {
            path,
            markets,
            clock,
            loaded: Mutex::new(None),
        }
    }

    /// The file.
    pub fn path(&self) -> &std::path::Path {
        &self.path
    }

    fn trading_day(&self, market: Market) -> u32 {
        let now = (self.clock)();
        let params = self
            .markets
            .get(&market)
            .cloned()
            .unwrap_or_else(|| MarketParams::default_for(market));
        params
            .trading_date(now)
            .map_or_else(|_| date_key(now.date_naive()), date_key)
    }

    /// The file's quotes, read again when it changed.
    fn current(&self) -> Result<(BTreeMap<SymbolKey, FileQuote>, i64), QuoteError> {
        let meta = std::fs::metadata(&self.path)
            .map_err(|e| QuoteError::Unavailable(format!("{}: {e}", self.path.display())))?;
        let stamp = (meta.modified().unwrap_or(SystemTime::UNIX_EPOCH), meta.len());
        let mut guard = self.loaded.lock().unwrap_or_else(|p| p.into_inner());
        if guard.as_ref().is_none_or(|l| l.stamp != stamp) {
            let quotes = std::fs::read_to_string(&self.path)
                .map_err(|e| format!("{}: {e}", self.path.display()))
                .and_then(|text| parse(&text, &self.path));
            *guard = Some(Loaded { stamp, quotes });
        }
        let Some(loaded) = guard.as_ref() else {
            return Err(QuoteError::Unavailable(format!("{}: not loaded", self.path.display())));
        };
        match &loaded.quotes {
            Ok(q) => Ok((q.clone(), micros(stamp.0))),
            Err(e) => Err(QuoteError::Unavailable(e.clone())),
        }
    }
}

#[async_trait]
impl QuoteSource for FileQuoteSource {
    fn name(&self) -> &'static str {
        "file"
    }

    async fn fetch(&self, symbols: &[QuoteSymbol]) -> Result<QuoteResponse, QuoteError> {
        let (quotes, mtime_us) = self.current()?;
        let mut resp = QuoteResponse::default();
        for s in symbols {
            let found = s.key().and_then(|k| quotes.get(&k));
            let Some(q) = found else {
                resp.unknown.push(s.clone());
                continue;
            };
            resp.quotes.push(QuoteSnapshot {
                market: s.market,
                symbol: s.symbol.clone(),
                trading_day: q.trading_day.unwrap_or_else(|| self.trading_day(q.market)),
                last: q.last.clone(),
                bid: q.bid.clone(),
                ask: q.ask.clone(),
                prev_close: q.prev_close.clone(),
                close: q.close.clone(),
                ts_us: q.ts_us.unwrap_or(mtime_us),
                status: q.status,
                ..QuoteSnapshot::default()
            });
        }
        Ok(resp)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn clock() -> Clock {
        // 2026-10-30 03:00 UTC: trading day 20261030 in both markets.
        let t = chrono::DateTime::parse_from_rfc3339("2026-10-30T03:00:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        Arc::new(move || t)
    }

    fn wanted() -> Vec<QuoteSymbol> {
        vec![
            QuoteSymbol {
                market: 2,
                symbol: "600519".into(),
            },
            QuoteSymbol {
                market: 1,
                symbol: "EURUSD".into(),
            },
            QuoteSymbol {
                market: 1,
                symbol: "GBPUSD".into(),
            },
        ]
    }

    fn write(path: &std::path::Path, text: &str) {
        // A distinct modification time for every write.
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(path, text).unwrap();
    }

    #[tokio::test]
    async fn quotes_follow_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("quotes.toml");
        let src = FileQuoteSource::new(path.clone(), BTreeMap::new(), clock());
        assert_eq!(src.name(), "file");
        assert_eq!(src.path(), path);
        // No file: the source is down.
        assert!(matches!(src.fetch(&wanted()).await, Err(QuoteError::Unavailable(_))));
        write(&path, "[[quote]]\nmarket = \"cna\"\nsymbol = \"600519\"\nlast = \"1710.00\"\nprev_close = \"1700.00\"\n\n[[quote]]\nmarket = \"fx\"\nsymbol = \"EURUSD\"\nbid = \"1.08345\"\nask = \"1.08347\"\nstatus = \"halted\"\ntrading_day = 20261029\nts_us = 5\n");
        let r = src.fetch(&wanted()).await.unwrap();
        assert_eq!(r.quotes.len(), 2);
        assert_eq!(
            r.unknown,
            vec![QuoteSymbol {
                market: 1,
                symbol: "GBPUSD".into()
            }]
        );
        let a = &r.quotes[0];
        assert_eq!(
            (
                a.symbol.as_str(),
                a.last.as_deref(),
                a.prev_close.as_deref(),
                a.trading_day,
                a.status
            ),
            (
                "600519",
                Some("1710.00"),
                Some("1700.00"),
                20261030,
                QuoteStatus::Normal
            )
        );
        assert!(
            a.ts_us > 1_700_000_000_000_000,
            "the file's modification time: {}",
            a.ts_us
        );
        a.validate().unwrap();
        let f = &r.quotes[1];
        assert_eq!(
            (f.bid.as_deref(), f.ask.as_deref(), f.status, f.trading_day, f.ts_us),
            (Some("1.08345"), Some("1.08347"), QuoteStatus::Halted, 20261029, 5)
        );
        // A change is picked up at the next fetch.
        write(
            &path,
            "[[quote]]\nmarket = \"cna\"\nsymbol = \"600519\"\nlast = \"1720.00\"\n",
        );
        let r = src.fetch(&wanted()).await.unwrap();
        assert_eq!(
            (r.quotes.len(), r.quotes[0].last.as_deref(), r.unknown.len()),
            (1, Some("1720.00"), 2)
        );
        // An invalid file makes every fetch fail until it is fixed.
        write(
            &path,
            "[[quote]]\nmarket = \"cna\"\nsymbol = \"600519\"\nlast = \"-1\"\n",
        );
        let err = src.fetch(&wanted()).await.unwrap_err();
        assert!(
            matches!(&err, QuoteError::Unavailable(e) if e.contains("positive decimal")),
            "{err}"
        );
        write(&path, "[[quote]]\nmarket = \"nyse\"\nsymbol = \"IBM\"\n");
        assert!(src.fetch(&wanted()).await.is_err());
        write(
            &path,
            "[[quote]]\nmarket = \"cna\"\nsymbol = \"600519\"\nlast = \"1730.00\"\nvenue = \"x\"\n",
        );
        assert!(
            src.fetch(&wanted()).await.is_err(),
            "unknown fields are refused in the file"
        );
        write(&path, "");
        let r = src.fetch(&wanted()).await.unwrap();
        assert_eq!((r.quotes.len(), r.unknown.len()), (0, 3));
        std::fs::remove_file(&path).unwrap();
        assert!(src.fetch(&wanted()).await.is_err());
    }
}
