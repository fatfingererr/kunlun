//! From the rows of a source to the rows of the master: status, flags, base price, limits and
//! order sizes ([`normalize`]); whether a pre-open list is already the source's list of the new
//! day ([`rolled`]); the checks before a publication ([`validate`]); the differences a
//! confirmation finds ([`mismatch`]).
//!
//! # Two ways to the limits
//!
//! | Mode | When | Base price | Limits | Flags |
//! |---|---|---|---|---|
//! | the source's values | a confirmation, an attempt after the opening auction started, or a source that already serves the new day ([`rolled`]) | the source's previous close (`f18`; Sina: `settlement`) | the source's (`f350`/`f351`, `-` = none; Sina has none, so they are computed from the base) | the name's, plus the ex-dividend list |
//! | computed | a pre-open attempt on a source still serving the previous day | the previous day's close (the last price; the previous close when it has none, a suspended share), corrected to the reference price on an ex-date ([`reference_price_m`]) | the board's rule ([`limits_m`]) | the name's without its ex-date and new-listing prefixes (those are the previous day's), plus the ex-dividend list and the listing's trading day |
//!
//! A share without limits gets the `no_limit` flag. Within its first trading days a new listing
//! has no limit ([`listing_day_index`]); without a listing date (Sina) a name with the `N` or `C`
//! prefix stands for one (on BSE only `N`).
//!
//! # Status
//!
//! Eastmoney's trading status `f292`: 7 (delisted or merged) is dropped, 9 (issued, not listed
//! yet) is `pending`, a value of `[markets.cna.instruments] suspended_codes` is `suspended`,
//! anything else is `normal` (an unknown value is counted and logged). A row without a code of
//! six digits or a board, or a second row of one code, is dropped.

use std::collections::{BTreeMap, BTreeSet};

use chrono::NaiveDate;
use kunlun_common::instrument::{
    day_of_number, flags_from_name, limits_m, listing_day_index, order_sizes, reference_price_m, round_half_up_div,
    Board, Flags, InstrumentRow, InstrumentStatus, LimitCfg, LimitSource, CNA_PX_SCALE,
};
use kunlun_common::market::parse_scaled;

use super::source::{ExdivRow, RawInstrument};
use crate::store::instruments::InstrumentRecord;

/// Eastmoney's trading status of a listed, trading share.
pub const STATUS_TRADING: i64 = 3;
/// Eastmoney's trading status of a delisted or merged share.
pub const STATUS_DELISTED: i64 = 7;
/// Eastmoney's trading status of a share issued but not listed yet.
pub const STATUS_NOT_LISTED: i64 = 9;

/// What [`normalize`] needs besides the rows.
pub struct Context<'a> {
    /// The trading day the rows are for.
    pub day: NaiveDate,
    /// Take the source's base prices and limits (see the module documentation).
    pub use_source: bool,
    /// Name of the source (stored with every row).
    pub source: &'a str,
    /// Limit rules.
    pub limits: &'a LimitCfg,
    /// Trading status values of a suspended share.
    pub suspended_codes: &'a [i64],
    /// The day's ex-dividend list by code.
    pub exdiv: &'a BTreeMap<String, ExdivRow>,
    /// Trading days (the listing's trading day of a new share).
    pub is_trading_day: &'a dyn Fn(NaiveDate) -> bool,
}

/// What [`normalize`] dropped or noticed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Skipped {
    /// Delisted rows.
    pub delisted: u32,
    /// Rows without a usable code or board.
    pub malformed: u32,
    /// Second rows of a code.
    pub duplicate: u32,
    /// Prices that could not be read at the master's scale.
    pub bad_price: u32,
    /// Unknown trading status values, with their counts.
    pub unknown_status: BTreeMap<i64, u32>,
}

/// The rows of the master and what was dropped.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Normalized {
    /// Rows by code.
    pub records: Vec<InstrumentRecord>,
    /// What was dropped or noticed.
    pub skipped: Skipped,
}

/// A decimal price at the master's scale; `None` when it cannot be read or would lose digits.
pub fn price_m(text: &str) -> Option<i64> {
    let (m, s) = parse_scaled(text.trim()).ok()?;
    if s <= CNA_PX_SCALE {
        m.checked_mul(10i64.checked_pow(u32::from(CNA_PX_SCALE - s))?)
    } else {
        let d = 10i64.checked_pow(u32::from(s - CNA_PX_SCALE))?;
        (m % d == 0).then_some(m / d)
    }
}

/// Whether a pre-open list already is the source's list of the new day: at least `cleared_pct`
/// percent of its trading rows have no last price (the source cleared them for the new day). 0
/// never says so.
pub fn rolled(rows: &[RawInstrument], cleared_pct: u8) -> bool {
    let trading: Vec<&RawInstrument> = rows
        .iter()
        .filter(|r| r.trade_status.is_none_or(|s| s == STATUS_TRADING))
        .collect();
    if cleared_pct == 0 || trading.is_empty() {
        return false;
    }
    let cleared = trading.iter().filter(|r| r.last.is_none()).count();
    cleared * 100 >= trading.len() * usize::from(cleared_pct)
}

fn exdiv_flags(e: &ExdivRow) -> Flags {
    let mut f = Flags::NONE;
    if e.cash_per_10.mantissa > 0 {
        f |= Flags::EX_DIVIDEND;
    }
    if e.shares_per_10.mantissa > 0 {
        f |= Flags::EX_RIGHTS;
    }
    f
}

/// The rows of the master from the rows of a source (see the module documentation).
pub fn normalize(raw: Vec<RawInstrument>, ctx: &Context<'_>) -> Normalized {
    let mut out = Normalized::default();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for r in raw {
        let Some(board) = r
            .board
            .filter(|_| r.symbol.len() == 6 && r.symbol.bytes().all(|b| b.is_ascii_digit()))
        else {
            out.skipped.malformed += 1;
            continue;
        };
        let status = match r.trade_status {
            Some(STATUS_DELISTED) => {
                out.skipped.delisted += 1;
                continue;
            }
            Some(STATUS_NOT_LISTED) => InstrumentStatus::Pending,
            Some(s) if ctx.suspended_codes.contains(&s) => InstrumentStatus::Suspended,
            Some(STATUS_TRADING) | None => InstrumentStatus::Normal,
            Some(other) => {
                *out.skipped.unknown_status.entry(other).or_insert(0) += 1;
                InstrumentStatus::Normal
            }
        };
        if !seen.insert(r.symbol.clone()) {
            out.skipped.duplicate += 1;
            continue;
        }
        let mut bad = 0u32;
        let mut px = |t: &Option<String>| -> Option<i64> {
            let v = t.as_deref()?;
            let m = price_m(v);
            if m.is_none() {
                bad += 1;
            }
            m
        };
        let last = px(&r.last);
        let prev_close = px(&r.prev_close);
        let src_up = px(&r.limit_up);
        let src_down = px(&r.limit_down);
        out.skipped.bad_price += bad;
        let list_date = r.list_date.filter(|d| day_of_number(*d).is_some());
        let ipo_day = list_date
            .and_then(day_of_number)
            .and_then(|d| listing_day_index(d, ctx.day, ctx.is_trading_day));
        let ex = ctx.exdiv.get(&r.symbol);
        let name_flags = flags_from_name(&r.name);
        let has_source_limits = r.limit_up.is_some() || r.limit_down.is_some() || r.trade_status.is_some();
        let new_listing_by_name = list_date.is_none()
            && name_flags.contains(Flags::NEW_LISTING)
            && (board != Board::Bse || r.name.trim_start().starts_with('N'));
        let free_ipo = |idx: Option<u32>| idx.is_some_and(|i| i >= 1 && i <= ctx.limits.ipo_free_days(board).max(1));
        let (base, limits, source_limits, mut flags) = if ctx.use_source {
            let flags = name_flags | ex.map_or(Flags::NONE, exdiv_flags);
            if has_source_limits {
                let limits = match (src_up, src_down, prev_close) {
                    (Some(up), Some(down), Some(base)) if base > 0 => {
                        let pct = round_half_up_div(i128::from(up - base) * 100, i128::from(base));
                        Some((up, down, u8::try_from(pct).unwrap_or(0)))
                    }
                    (Some(up), Some(down), _) => Some((up, down, ctx.limits.pct(board, flags))),
                    _ => None,
                };
                (prev_close, limits, true, flags)
            } else {
                let limits = prev_close.and_then(|b| {
                    if new_listing_by_name {
                        None
                    } else {
                        limits_m(board, flags, ipo_day, b, ctx.limits)
                    }
                });
                (prev_close, limits, false, flags)
            }
        } else {
            let mut flags = name_flags.without(Flags::EX_DIVIDEND | Flags::EX_RIGHTS);
            if list_date.is_some() {
                flags = flags.without(Flags::NEW_LISTING);
                if free_ipo(ipo_day) {
                    flags |= Flags::NEW_LISTING;
                }
            }
            let mut base = last.or(prev_close);
            if let (Some(b), Some(e)) = (base, ex) {
                flags |= exdiv_flags(e);
                base = reference_price_m(b, CNA_PX_SCALE, e.cash_per_10, e.shares_per_10).or(Some(b));
            }
            let limits = match base {
                Some(_) if status == InstrumentStatus::Pending || new_listing_by_name => None,
                Some(b) => limits_m(board, flags, ipo_day, b, ctx.limits),
                None => None,
            };
            (base, limits, false, flags)
        };
        if limits.is_none() {
            flags |= Flags::NO_LIMIT;
        }
        let (min_qty, qty_step) = order_sizes(board);
        out.records.push(InstrumentRecord {
            row: InstrumentRow {
                symbol: r.symbol,
                exchange: board.exchange().as_u8(),
                board: board.as_u8(),
                name: r.name,
                status: status.as_u8(),
                flags,
                prev_close_m: base,
                limit_up_m: limits.map(|l| l.0),
                limit_down_m: limits.map(|l| l.1),
                limit_source: if source_limits {
                    LimitSource::Source.as_u8()
                } else {
                    LimitSource::Computed.as_u8()
                },
                limit_pct: limits.map(|l| l.2),
                min_qty,
                qty_step,
                list_date,
                total_shares: r.total_shares,
                float_shares: r.float_shares,
                industry: r.industry,
            },
            px_scale: CNA_PX_SCALE,
            source: ctx.source.to_string(),
        });
    }
    out.records.sort_by(|a, b| a.row.symbol.cmp(&b.row.symbol));
    out
}

/// The checks a version passes before it is published: at least `min_rows` rows, a row on every
/// board of `boards`, and limits around the base price (`0 < down < base < up`) on every row
/// that has both.
pub fn validate(records: &[InstrumentRecord], boards: &[Board], min_rows: u32) -> Result<(), String> {
    let n = records.len();
    if u32::try_from(n).unwrap_or(u32::MAX) < min_rows {
        return Err(format!("{n} rows; at least {min_rows} are required"));
    }
    let empty: Vec<&str> = boards
        .iter()
        .filter(|b| !records.iter().any(|r| r.row.board == b.as_u8()))
        .map(|b| b.as_str())
        .collect();
    if !empty.is_empty() {
        return Err(format!("no rows on {}", empty.join(",")));
    }
    let bad: Vec<&str> = records
        .iter()
        .filter(|r| match (r.row.limit_down_m, r.row.prev_close_m, r.row.limit_up_m) {
            (Some(d), Some(b), Some(u)) => !(0 < d && d < b && b < u),
            (Some(d), None, Some(u)) => !(0 < d && d < u),
            _ => false,
        })
        .map(|r| r.row.symbol.as_str())
        .collect();
    if !bad.is_empty() {
        let shown: Vec<&str> = bad.iter().take(5).copied().collect();
        return Err(format!(
            "{} rows with limits not around their base price ({})",
            bad.len(),
            shown.join(",")
        ));
    }
    Ok(())
}

/// Differences between two versions of a day: codes only in one, and codes whose name, base
/// price or limits differ.
pub fn mismatch(old: &[InstrumentRecord], new: &[InstrumentRecord]) -> u32 {
    let a: BTreeMap<&str, &InstrumentRow> = old.iter().map(|r| (r.row.symbol.as_str(), &r.row)).collect();
    let b: BTreeMap<&str, &InstrumentRow> = new.iter().map(|r| (r.row.symbol.as_str(), &r.row)).collect();
    let mut n = 0u32;
    for (k, x) in &a {
        match b.get(k) {
            None => n += 1,
            Some(y)
                if x.name != y.name
                    || x.prev_close_m != y.prev_close_m
                    || x.limit_up_m != y.limit_up_m
                    || x.limit_down_m != y.limit_down_m =>
            {
                n += 1
            }
            Some(_) => {}
        }
    }
    n + u32::try_from(b.keys().filter(|k| !a.contains_key(*k)).count()).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use chrono::Datelike;
    use kunlun_common::market::Price;

    use super::*;

    fn day() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 11, 12).unwrap()
    }

    fn weekdays(d: NaiveDate) -> bool {
        d.weekday().number_from_monday() <= 5
    }

    /// A row of the source's list before the open: the last price is the previous day's close.
    fn raw(symbol: &str, name: &str, last: Option<&str>, prev: &str, list_date: u32) -> RawInstrument {
        RawInstrument {
            symbol: symbol.into(),
            board: kunlun_common::instrument::board_of(symbol),
            name: name.into(),
            last: last.map(str::to_string),
            prev_close: Some(prev.into()),
            limit_up: Some("99.99".into()),
            limit_down: Some("0.01".into()),
            list_date: Some(list_date),
            total_shares: Some(1_000_000),
            float_shares: Some(500_000),
            industry: Some("银行Ⅱ".into()),
            trade_status: Some(STATUS_TRADING),
        }
    }

    fn exdiv() -> BTreeMap<String, ExdivRow> {
        let p = |m, s| Price::new(m, s).unwrap();
        [
            ExdivRow {
                symbol: "688777".into(),
                cash_per_10: p(1, 0),
                shares_per_10: Price::ZERO,
            },
            ExdivRow {
                symbol: "301608".into(),
                cash_per_10: p(754, 3),
                shares_per_10: Price::ZERO,
            },
            ExdivRow {
                symbol: "300999".into(),
                cash_per_10: Price::ZERO,
                shares_per_10: p(10, 0),
            },
        ]
        .into_iter()
        .map(|r| (r.symbol.clone(), r))
        .collect()
    }

    fn run(rows: Vec<RawInstrument>, use_source: bool, source: &str) -> Normalized {
        let limits = LimitCfg::default();
        let ex = exdiv();
        let ctx = Context {
            day: day(),
            use_source,
            source,
            limits: &limits,
            suspended_codes: &[5],
            exdiv: &ex,
            is_trading_day: &weekdays,
        };
        normalize(rows, &ctx)
    }

    fn row<'a>(n: &'a Normalized, symbol: &str) -> &'a InstrumentRow {
        &n.records
            .iter()
            .find(|r| r.row.symbol == symbol)
            .unwrap_or_else(|| panic!("{symbol} missing"))
            .row
    }

    #[test]
    fn preopen_limits_are_computed_from_the_previous_close() {
        let rows = vec![
            raw("000001", "平安银行", Some("11.71"), "11.60", 19910403),
            raw("000010", "*ST美丽", Some("1.12"), "1.10", 19951027),
            raw("300750", "宁德时代", Some("246.66"), "240.00", 20180611),
            raw("688777", "中控技术", Some("72.64"), "75.17", 20201124),
            raw("301608", "博实结", Some("65.20"), "64.00", 20240801),
            raw("300999", "某某科技", Some("20.00"), "19.50", 20200101),
            raw("001381", "皇冠新材", Some("41.42"), "40.00", 20261103),
            raw("688827", "C钶锐", Some("108.10"), "100.00", 20261110),
            // Suspended the day before: no last price, the previous close stands.
            raw("600000", "浦发银行", None, "10.17", 19991110),
            // Yesterday's ex-date prefix and an issued share not listed yet.
            raw("603998", "XD方盛制", Some("9.88"), "9.98", 20100101),
            RawInstrument {
                list_date: None,
                trade_status: Some(STATUS_NOT_LISTED),
                last: None,
                ..raw("920309", "菊乐股份", None, "31.92", 0)
            },
        ];
        let n = run(rows, false, "eastmoney");
        assert_eq!(n.records.len(), 11);
        let lim = |s: &str| {
            let r = row(&n, s);
            (
                r.prev_close_m,
                r.limit_up_m,
                r.limit_down_m,
                r.limit_pct,
                r.limit_source,
            )
        };
        assert_eq!(lim("000001"), (Some(1171), Some(1288), Some(1054), Some(10), 1));
        assert_eq!(lim("000010"), (Some(112), Some(123), Some(101), Some(10), 1));
        assert_eq!(lim("300750"), (Some(24666), Some(29599), Some(19733), Some(20), 1));
        assert_eq!(
            lim("688777"),
            (Some(7254), Some(8705), Some(5803), Some(20), 1),
            "the ex-dividend reference price"
        );
        assert_eq!(lim("301608"), (Some(6512), Some(7814), Some(5210), Some(20), 1));
        assert_eq!(
            lim("300999"),
            (Some(1000), Some(1200), Some(800), Some(20), 1),
            "10 bonus shares per 10 halve the price"
        );
        assert_eq!(
            lim("001381"),
            (Some(4142), Some(4556), Some(3728), Some(10), 1),
            "the eighth day of the listing"
        );
        assert_eq!(
            lim("688827"),
            (Some(10810), None, None, None, 1),
            "the third day of the listing"
        );
        assert_eq!(lim("600000"), (Some(1017), Some(1119), Some(915), Some(10), 1));
        // Flags: the list's ex-dates, the listing's day, never the previous day's prefixes.
        assert_eq!(row(&n, "688777").flags, Flags::EX_DIVIDEND);
        assert_eq!(row(&n, "300999").flags, Flags::EX_RIGHTS);
        assert_eq!(row(&n, "603998").flags, Flags::NONE, "XD of the previous day");
        assert_eq!(row(&n, "688827").flags, Flags::NEW_LISTING | Flags::NO_LIMIT);
        assert_eq!(row(&n, "001381").flags, Flags::NONE, "no longer new on its eighth day");
        assert_eq!(row(&n, "000010").flags, Flags::RISK_WARNING | Flags::DELISTING_RISK);
        let p = row(&n, "920309");
        assert_eq!(
            (p.status, p.limit_up_m, p.flags, p.board, p.exchange),
            (InstrumentStatus::Pending.as_u8(), None, Flags::NO_LIMIT, 5, 3)
        );
        // Order sizes, codes, the rest as given.
        let star = row(&n, "688777");
        assert_eq!((star.min_qty, star.qty_step, star.board, star.exchange), (200, 1, 2, 1));
        let r = row(&n, "000001");
        assert_eq!(
            (
                r.min_qty,
                r.qty_step,
                r.list_date,
                r.total_shares,
                r.industry.as_deref()
            ),
            (100, 100, Some(19910403), Some(1_000_000), Some("银行Ⅱ"))
        );
        assert!(n.records.windows(2).all(|w| w[0].row.symbol < w[1].row.symbol));
        assert!(n.records.iter().all(|r| r.source == "eastmoney" && r.px_scale == 2));
    }

    #[test]
    fn the_sources_values_are_taken_when_they_are_the_days() {
        let mut ex_row = raw("688777", "XD中控技", None, "72.54", 20201124);
        ex_row.limit_up = Some("87.05".into());
        ex_row.limit_down = Some("58.03".into());
        let mut new = raw("688827", "C钶锐", None, "108.1", 20261110);
        new.limit_up = None;
        new.limit_down = None;
        let mut st = raw("000010", "*ST美丽", None, "1.12", 19951027);
        st.limit_up = Some("1.23".into());
        st.limit_down = Some("1.01".into());
        let mut bse = raw("920306", "天元重工", None, "7.14", 20261029);
        bse.limit_up = Some("9.28".into());
        bse.limit_down = Some("5.0".into());
        let n = run(vec![ex_row, new, st, bse], true, "eastmoney");
        let r = row(&n, "688777");
        assert_eq!(
            (
                r.prev_close_m,
                r.limit_up_m,
                r.limit_down_m,
                r.limit_pct,
                r.limit_source
            ),
            (Some(7254), Some(8705), Some(5803), Some(20), 2)
        );
        assert_eq!(r.flags, Flags::EX_DIVIDEND, "the name's prefix and the list agree");
        let r = row(&n, "688827");
        assert_eq!(
            (r.limit_up_m, r.limit_source, r.flags),
            (None, 2, Flags::NEW_LISTING | Flags::NO_LIMIT)
        );
        assert_eq!(row(&n, "000010").limit_pct, Some(10));
        let r = row(&n, "920306");
        assert_eq!(
            (r.prev_close_m, r.limit_up_m, r.limit_down_m, r.limit_pct),
            (Some(714), Some(928), Some(500), Some(30)),
            "5.0 is 5.00"
        );
    }

    #[test]
    fn statuses_and_dropped_rows() {
        let mut rows = vec![
            RawInstrument {
                trade_status: Some(STATUS_DELISTED),
                ..raw("000003", "PT金田A", None, "2.71", 19910703)
            },
            RawInstrument {
                trade_status: Some(5),
                ..raw("000004", "某某股份", None, "5.00", 19910703)
            },
            RawInstrument {
                trade_status: Some(4),
                ..raw("000005", "其他股份", Some("5.00"), "5.00", 19910703)
            },
            RawInstrument {
                board: None,
                ..raw("200002", "万  科Ｂ", Some("1.00"), "1.00", 19910703)
            },
            RawInstrument {
                symbol: "60051".into(),
                ..raw("600519", "贵州茅台", Some("1690.5"), "1700", 20010827)
            },
            raw("600519", "贵州茅台", Some("1690.5"), "1700", 20010827),
            raw("600519", "贵州茅台", Some("1690.5"), "1700", 20010827),
            raw("600520", "某某", Some("1.234"), "1.20", 20010827),
        ];
        rows[5].industry = None;
        let n = run(rows, false, "eastmoney");
        assert_eq!(
            n.records.iter().map(|r| r.row.symbol.as_str()).collect::<Vec<_>>(),
            ["000004", "000005", "600519", "600520"]
        );
        assert_eq!(
            row(&n, "000004").status,
            InstrumentStatus::Suspended.as_u8(),
            "a configured suspended code"
        );
        assert_eq!(
            row(&n, "000005").status,
            InstrumentStatus::Normal.as_u8(),
            "an unknown code is normal"
        );
        assert_eq!(row(&n, "600519").limit_up_m, Some(185_955));
        assert_eq!(
            row(&n, "600520").prev_close_m,
            Some(120),
            "a last price finer than the scale is unusable"
        );
        assert_eq!(
            n.skipped,
            Skipped {
                delisted: 1,
                malformed: 2,
                duplicate: 1,
                bad_price: 1,
                unknown_status: BTreeMap::from([(4, 1)])
            }
        );
        assert_eq!(
            (
                price_m("5.0"),
                price_m("11.81"),
                price_m("3"),
                price_m("1.235"),
                price_m("1.230"),
                price_m("x")
            ),
            (Some(500), Some(1181), Some(300), None, Some(123), None)
        );
    }

    #[test]
    fn the_fallback_computes_every_limit() {
        let sina = |symbol: &str, name: &str, last: Option<&str>, prev: &str| RawInstrument {
            symbol: symbol.into(),
            board: kunlun_common::instrument::board_of(symbol),
            name: name.into(),
            last: last.map(str::to_string),
            prev_close: Some(prev.into()),
            ..RawInstrument::default()
        };
        let rows = vec![
            sina("000001", "平安银行", Some("11.710"), "11.600"),
            sina("688827", "C钶锐", Some("108.100"), "100.000"),
            sina("920002", "N万达", Some("50.580"), "49.000"),
            sina("920003", "C中诚", Some("13.770"), "13.000"),
            sina("688777", "中控技术", Some("72.640"), "75.170"),
        ];
        let n = run(rows.clone(), false, "sina");
        let r = row(&n, "000001");
        assert_eq!(
            (r.limit_up_m, r.limit_down_m, r.limit_source, r.list_date, r.status),
            (Some(1288), Some(1054), 1, None, 1)
        );
        assert_eq!(
            row(&n, "688827").limit_up_m,
            None,
            "C without a listing date: a new listing"
        );
        assert_eq!(row(&n, "920002").limit_up_m, None, "N on BSE");
        assert_eq!(row(&n, "920003").limit_up_m, Some(1790), "C on BSE has a limit");
        assert_eq!(row(&n, "688777").limit_up_m, Some(8705));
        assert!(n.records.iter().all(|r| r.source == "sina"));
        // A Sina list of the new day: its settlement is the base, the limits are computed.
        let rolled_rows: Vec<RawInstrument> = rows
            .into_iter()
            .map(|r| RawInstrument {
                last: None,
                prev_close: if r.symbol == "000001" {
                    Some("11.71".into())
                } else {
                    r.prev_close.clone()
                },
                ..r
            })
            .collect();
        assert!(rolled(&rolled_rows, 90));
        let n = run(rolled_rows, true, "sina");
        let r = row(&n, "000001");
        assert_eq!(
            (r.prev_close_m, r.limit_up_m, r.limit_source),
            (Some(1171), Some(1288), 1)
        );
    }

    #[test]
    fn a_source_of_the_new_day_is_recognized() {
        let trading = |last: Option<&str>| raw("000001", "平安银行", last, "11.71", 19910403);
        let mut rows: Vec<RawInstrument> = (0..9).map(|_| trading(None)).collect();
        rows.push(trading(Some("11.81")));
        // Delisted and not yet listed rows do not count.
        rows.push(RawInstrument {
            trade_status: Some(STATUS_DELISTED),
            ..trading(Some("1.00"))
        });
        assert!(rolled(&rows, 90));
        assert!(!rolled(&rows, 95));
        assert!(!rolled(&rows, 0), "0 never");
        rows.push(trading(Some("11.81")));
        assert!(!rolled(&rows, 90), "9 of 11");
        assert!(!rolled(&[], 90));
    }

    fn rec(symbol: &str, base: i64, up: Option<i64>, down: Option<i64>) -> InstrumentRecord {
        let n = run(
            vec![raw(symbol, "某某", Some("10.00"), "10.00", 19910403)],
            false,
            "eastmoney",
        );
        let mut r = n.records[0].clone();
        r.row.prev_close_m = Some(base);
        r.row.limit_up_m = up;
        r.row.limit_down_m = down;
        r
    }

    #[test]
    fn checks_before_a_publication() {
        let boards = [Board::SseMain, Board::SzseMain];
        let ok = vec![
            rec("600000", 1017, Some(1119), Some(915)),
            rec("000001", 1171, Some(1288), Some(1054)),
            rec("000002", 320, None, None),
        ];
        assert_eq!(validate(&ok, &boards, 3), Ok(()));
        assert!(validate(&ok, &boards, 4).unwrap_err().contains("at least 4"));
        assert!(validate(&ok, &[Board::SseMain, Board::Star], 1)
            .unwrap_err()
            .contains("no rows on star"));
        let mut bad = ok.clone();
        bad.push(rec("600001", 1000, Some(990), Some(900)));
        bad.push(rec("600002", 1000, Some(1100), Some(0)));
        let e = validate(&bad, &boards, 1).unwrap_err();
        assert!(
            e.starts_with("2 rows with limits") && e.contains("600001,600002"),
            "{e}"
        );
    }

    #[test]
    fn differences_of_a_confirmation() {
        let old = vec![
            rec("600000", 1017, Some(1119), Some(915)),
            rec("000001", 1171, Some(1288), Some(1054)),
            rec("000002", 320, Some(352), Some(288)),
        ];
        assert_eq!(mismatch(&old, &old), 0);
        let mut new = old.clone();
        new[0].row.limit_up_m = Some(1120);
        new[1].row.name = "XD平安银".into();
        new.remove(2);
        new.push(rec("001381", 4142, Some(4556), Some(3728)));
        assert_eq!(mismatch(&old, &new), 4, "two changed, one gone, one new");
        let mut flags_only = old.clone();
        flags_only[0].row.flags = Flags::EX_DIVIDEND;
        assert_eq!(mismatch(&old, &flags_only), 0, "flags and counts are not compared");
    }
}
