//! Files maintained by hand: opening lots (`[opening] file`) and manual marks
//! (`[marks] manual_file`).
//!
//! Every account starts flat; the opening file is only for manual adjustments. It lists FIFO
//! lots opened on earlier trading days, imported once per file content at startup (the content
//! hash is recorded, so restarting with the same file does not book its lots twice):
//!
//! ```toml
//! [[lot]]
//! full_account = "A0010000001"
//! market = "cna"
//! symbol = "600519"
//! trade_class = "cash"        # optional, default cash
//! open_day = 20261029         # before the market's current trading day
//! qty = 1000                  # signed: negative for a short lot
//! px = "1700.00"
//! fee = "1.70"                # optional unreleased opening fee, default 0
//! tax = "0"                   # optional unreleased opening tax, default 0
//! open_exec_id = "SEED-1"     # optional, default derived from the file hash and position
//! open_order_id = 0           # optional
//! ```
//!
//! The manual-mark file overrides every other mark source for the symbols it lists and is
//! reloaded whenever its modification time changes; removing an entry (or the file) returns the
//! symbol to its other sources:
//!
//! ```toml
//! [[mark]]
//! market = "cna"
//! symbol = "600519"
//! price = "1700.00"
//! ```
//!
//! Both files may reference environment variables (`${NAME}`) like the configuration file.

use std::collections::BTreeMap;
use std::path::Path;

use kunlun_common::account_id::FullAccount;
use kunlun_common::market::{Market, Price};
use kunlun_common::position::{Amount, SymbolKey, TradeClass};
use serde::Deserialize;

use crate::engine::actor::EngineSettings;
use crate::engine::mark::MarkEntry;
use crate::intake::decode::DecodeCtx;
use crate::store::dto::LotDto;
use crate::store::wal::SeedLotDto;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct MarksFile {
    #[serde(default)]
    mark: Vec<ManualMark>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ManualMark {
    market: Market,
    symbol: String,
    #[serde(with = "crate::store::dto::price_str")]
    price: Price,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct OpeningFile {
    #[serde(default)]
    lot: Vec<OpeningLot>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct OpeningLot {
    full_account: FullAccount,
    market: Market,
    symbol: String,
    #[serde(default)]
    trade_class: TradeClass,
    open_day: u32,
    qty: i64,
    #[serde(with = "crate::store::dto::price_str")]
    px: Price,
    #[serde(default)]
    fee: Amount,
    #[serde(default)]
    tax: Amount,
    #[serde(default)]
    open_exec_id: Option<String>,
    #[serde(default)]
    open_order_id: u64,
}

/// FNV-1a 64-bit hash of `bytes` as 16 hex digits.
pub fn content_hash(bytes: &[u8]) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h:016x}")
}

fn read(path: &Path) -> Result<String, String> {
    kunlun_common::config::read_config_file(path).map_err(|e| e.to_string())
}

/// Manual marks of `path`, observed at `now_us`.
pub fn load_manual_marks(path: &Path, now_us: i64) -> Result<BTreeMap<SymbolKey, MarkEntry>, String> {
    let text = read(path)?;
    let file: MarksFile = kunlun_common::config::parse_toml(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut out = BTreeMap::new();
    for m in file.mark {
        if m.symbol.trim().is_empty() {
            return Err(format!("{}: a mark has an empty symbol", path.display()));
        }
        if !m.price.is_positive() {
            return Err(format!("{}: mark of {} must be positive", path.display(), m.symbol));
        }
        out.insert(SymbolKey::new(m.market, &m.symbol), MarkEntry::new(m.price, now_us));
    }
    Ok(out)
}

/// Opening lots of `path` with the file's content hash. Currencies follow the same rules as
/// fills; a lot without a known currency or with a zero quantity or non-positive price is an
/// error, so a file is imported entirely or not at all.
pub fn load_opening(path: &Path, settings: &EngineSettings) -> Result<(String, Vec<SeedLotDto>), String> {
    let text = read(path)?;
    let hash = content_hash(text.as_bytes());
    let file: OpeningFile = kunlun_common::config::parse_toml(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    let ctx = DecodeCtx {
        markets: settings.markets.clone(),
        ccy_overrides: settings.ccy_overrides.clone(),
    };
    let mut lots = Vec::with_capacity(file.lot.len());
    for (i, l) in file.lot.into_iter().enumerate() {
        let at = |what: &str| format!("{} lot {}: {what}", path.display(), i + 1);
        if l.symbol.trim().is_empty() {
            return Err(at("empty symbol"));
        }
        if l.qty == 0 {
            return Err(at("zero quantity"));
        }
        if !l.px.is_positive() {
            return Err(at("price must be positive"));
        }
        let ccy = ctx
            .ccy_for(l.market, &l.symbol)
            .ok_or_else(|| at("no trade currency for the symbol"))?;
        lots.push(SeedLotDto {
            account: l.full_account,
            market: l.market,
            symbol: l.symbol,
            class: l.trade_class,
            ccy,
            lot: LotDto {
                open_exec_id: l.open_exec_id.unwrap_or_else(|| format!("SEED-{hash}-{}", i + 1)),
                open_order_day: l.open_day,
                open_order_id: l.open_order_id,
                open_day: l.open_day,
                qty: l.qty,
                px: l.px,
                fee: l.fee,
                tax: l.tax,
            },
        });
    }
    Ok((hash, lots))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::PositionConfig;

    #[test]
    fn manual_marks_parse_and_validate() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("marks.toml");
        std::fs::write(&p, "[[mark]]\nmarket = \"cna\"\nsymbol = \"600519\"\nprice = \"1700.00\"\n\n[[mark]]\nmarket = \"fx\"\nsymbol = \"EURUSD\"\nprice = \"1.08500\"\n").unwrap();
        let m = load_manual_marks(&p, 7).unwrap();
        assert_eq!(m.len(), 2);
        assert_eq!(
            m[&SymbolKey::new(Market::CnA, "600519")],
            MarkEntry::new("1700.00".parse().unwrap(), 7)
        );
        std::fs::write(&p, "").unwrap();
        assert!(load_manual_marks(&p, 7).unwrap().is_empty());
        std::fs::write(&p, "[[mark]]\nmarket = \"cna\"\nsymbol = \"600519\"\nprice = \"0\"\n").unwrap();
        assert!(load_manual_marks(&p, 7).is_err());
        std::fs::write(
            &p,
            "[[mark]]\nmarket = \"cna\"\nsymbol = \"600519\"\nprice = \"1\"\nnote = \"x\"\n",
        )
        .unwrap();
        assert!(load_manual_marks(&p, 7).is_err());
        assert!(load_manual_marks(&dir.path().join("none.toml"), 7).is_err());
    }

    #[test]
    fn opening_lots_parse_with_defaults_and_hash() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("opening.toml");
        let text = "[[lot]]\nfull_account = \"A0010000001\"\nmarket = \"cna\"\nsymbol = \"600519\"\nopen_day = 20261029\nqty = 1000\npx = \"1700.00\"\nfee = \"1.70\"\n\n\
                    [[lot]]\nfull_account = \"B0020000002\"\nmarket = \"fx\"\nsymbol = \"USDJPY\"\nopen_day = 20261029\nqty = -100000\npx = \"151.237\"\nopen_exec_id = \"X1\"\n";
        std::fs::write(&p, text).unwrap();
        let settings = EngineSettings::from_config(&PositionConfig::default());
        let (hash, lots) = load_opening(&p, &settings).unwrap();
        assert_eq!(hash, content_hash(text.as_bytes()));
        assert_eq!(lots.len(), 2);
        assert_eq!(lots[0].ccy, kunlun_common::position::Ccy::CNY);
        assert_eq!(lots[0].class, TradeClass::Cash);
        assert_eq!(lots[0].lot.fee, "1.70".parse().unwrap());
        assert_eq!(lots[0].lot.open_exec_id, format!("SEED-{hash}-1"));
        assert_eq!(
            (lots[1].ccy, lots[1].lot.qty, lots[1].lot.open_exec_id.as_str()),
            (kunlun_common::position::Ccy::JPY, -100_000, "X1")
        );
        std::fs::write(&p, "[[lot]]\nfull_account = \"A0010000001\"\nmarket = \"cna\"\nsymbol = \"600519\"\nopen_day = 20261029\nqty = 0\npx = \"1\"\n").unwrap();
        assert!(load_opening(&p, &settings).unwrap_err().contains("zero quantity"));
        assert_ne!(content_hash(b"a"), content_hash(b"b"));
    }
}
