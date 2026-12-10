//! One instrument on the client wire: a row of [`InstrumentsResponse`](crate::wire::client::InstrumentsResponse) (`0xA4`).
//!
//! ```text
//! row  [u16 row_len]                                   bytes that follow
//!      [u8 sym_len][symbol]
//!      [u8 exchange][u8 board][u8 status][u16 flags][u8 limit_source][u8 limit_pct]
//!      [u8 name_len][name UTF-8]
//!      [i64 prev_close_m][i64 limit_up_m][i64 limit_down_m]   i64::MIN when absent
//!      [u32 min_qty][u32 qty_step][u32 list_date]             list_date 0 when unknown
//!      [u8 industry_len][industry UTF-8]                      empty when unknown
//! ```
//!
//! `limit_pct` is 0 without limits. A reader takes `row_len` bytes, reads the fields it knows
//! from them and skips the rest, so a writer may append fields to a row without breaking older
//! readers; a row that ends after `list_date` (an older writer) has no industry. Codes are those of [`super`]; a code a reader does not know stays as it is.

use super::{Board, Flags, InstrumentExchange, InstrumentRow, InstrumentStatus, LimitSource};
use crate::wire::codec::{validate_symbol, Reader, WireError, WriteExt};

/// Value of an absent price.
pub const NO_PRICE: i64 = i64::MIN;
/// Bytes of a row besides its symbol, name and industry: the length prefix, the three string
/// lengths, seven bytes of codes and flags, three prices and three `u32` fields.
pub const ROW_FIXED_LEN: usize = 2 + 1 + 7 + 1 + 3 * 8 + 3 * 4 + 1;

/// One instrument as the client wire carries it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstrumentItem {
    /// Six-digit code.
    pub symbol: String,
    /// [`InstrumentExchange`] code.
    pub exchange: u8,
    /// [`Board`] code.
    pub board: u8,
    /// [`InstrumentStatus`] code.
    pub status: u8,
    /// Flags.
    pub flags: Flags,
    /// [`LimitSource`] code.
    pub limit_source: u8,
    /// Limit percentage; 0 without limits.
    pub limit_pct: u8,
    /// Exchange short name.
    pub name: String,
    /// Base price of the day.
    pub prev_close_m: Option<i64>,
    /// Upper price limit.
    pub limit_up_m: Option<i64>,
    /// Lower price limit.
    pub limit_down_m: Option<i64>,
    /// Smallest order in shares.
    pub min_qty: u32,
    /// Step above the smallest order in shares.
    pub qty_step: u32,
    /// Listing date (`YYYYMMDD`); 0 when unknown.
    pub list_date: u32,
    /// Industry, as the source classifies it; `None` when unknown.
    pub industry: Option<String>,
}

/// Bytes of `industry` on the wire, its length byte not included.
fn industry_len(industry: Option<&str>) -> usize {
    industry.map_or(0, str::len)
}

fn put_price(out: &mut Vec<u8>, p: Option<i64>) {
    out.put_i64(p.unwrap_or(NO_PRICE));
}

fn get_price(r: &mut Reader<'_>) -> Result<Option<i64>, WireError> {
    let v = r.i64()?;
    Ok((v != NO_PRICE).then_some(v))
}

impl InstrumentItem {
    /// Bytes of the row on the wire, its length prefix included.
    pub fn wire_len(&self) -> usize {
        ROW_FIXED_LEN + self.symbol.len() + self.name.len() + industry_len(self.industry.as_deref())
    }

    /// Typed `exchange`.
    pub fn exchange(&self) -> Option<InstrumentExchange> {
        InstrumentExchange::from_u8(self.exchange)
    }

    /// Typed `board`.
    pub fn board(&self) -> Option<Board> {
        Board::from_u8(self.board)
    }

    /// Typed `status`.
    pub fn status(&self) -> Option<InstrumentStatus> {
        InstrumentStatus::from_u8(self.status)
    }

    /// Typed `limit_source`.
    pub fn limit_source(&self) -> Option<LimitSource> {
        LimitSource::from_u8(self.limit_source)
    }

    /// Append the row.
    pub fn encode(&self, out: &mut Vec<u8>) -> Result<(), WireError> {
        validate_symbol(&self.symbol)?;
        let mut body = Vec::with_capacity(self.wire_len());
        body.put_str_u8("symbol", &self.symbol)?;
        body.put_u8(self.exchange);
        body.put_u8(self.board);
        body.put_u8(self.status);
        body.put_u16(self.flags.bits());
        body.put_u8(self.limit_source);
        body.put_u8(self.limit_pct);
        body.put_str_u8("name", &self.name)?;
        put_price(&mut body, self.prev_close_m);
        put_price(&mut body, self.limit_up_m);
        put_price(&mut body, self.limit_down_m);
        body.put_u32(self.min_qty);
        body.put_u32(self.qty_step);
        body.put_u32(self.list_date);
        body.put_str_u8("industry", self.industry.as_deref().unwrap_or_default())?;
        let len = u16::try_from(body.len()).map_err(|_| WireError::TooLong {
            field: "row",
            max: u16::MAX as usize,
            actual: body.len(),
        })?;
        out.put_u16(len);
        out.extend_from_slice(&body);
        Ok(())
    }

    /// Read one row; bytes of the row beyond the known fields are skipped.
    pub fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        let len = usize::from(r.u16()?);
        let mut row = Reader::new(r.bytes(len)?);
        let item = Self {
            symbol: row.symbol()?,
            exchange: row.u8()?,
            board: row.u8()?,
            status: row.u8()?,
            flags: Flags(row.u16()?),
            limit_source: row.u8()?,
            limit_pct: row.u8()?,
            name: row.str_u8("name")?,
            prev_close_m: get_price(&mut row)?,
            limit_up_m: get_price(&mut row)?,
            limit_down_m: get_price(&mut row)?,
            min_qty: row.u32()?,
            qty_step: row.u32()?,
            list_date: row.u32()?,
            industry: if row.remaining() > 0 {
                Some(row.str_u8("industry")?).filter(|s| !s.is_empty())
            } else {
                None
            },
        };
        let _ = row.rest();
        Ok(item)
    }
}

impl From<&InstrumentRow> for InstrumentItem {
    fn from(r: &InstrumentRow) -> Self {
        Self {
            symbol: r.symbol.clone(),
            exchange: r.exchange,
            board: r.board,
            status: r.status,
            flags: r.flags,
            limit_source: r.limit_source,
            limit_pct: r.limit_pct.unwrap_or(0),
            name: r.name.clone(),
            prev_close_m: r.prev_close_m,
            limit_up_m: r.limit_up_m,
            limit_down_m: r.limit_down_m,
            min_qty: r.min_qty,
            qty_step: r.qty_step,
            list_date: r.list_date.unwrap_or(0),
            industry: r.industry.clone(),
        }
    }
}

impl InstrumentRow {
    /// Bytes of the row on the client wire ([`InstrumentItem::wire_len`]).
    pub fn wire_len(&self) -> usize {
        ROW_FIXED_LEN + self.symbol.len() + self.name.len() + industry_len(self.industry.as_deref())
    }
}
