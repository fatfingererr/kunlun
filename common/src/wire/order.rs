//! K5 order messages from account to order, carried in a RedundantChannel envelope payload (`kind=Request`).
//!
//! The first byte identifies the message type. Subsequent fields are big-endian,
//! and strings have a u8 length prefix.
//!
//! ```text
//! OrderNew     [0x01][u64 order_id][11B full_account][str8 client_order_id][u8 market]
//!              [str8 symbol][u8 side][u8 ord_type][u8 tif][i64 price_mantissa][u8 price_scale][u64 qty]
//! OrderCancel  [0x02][u64 order_id][u64 orig_order_id][11B full_account]
//!              [str8 client_order_id][str8 orig_client_order_id]
//! OrderReplace [0x03][u64 order_id][u64 orig_order_id][11B full_account]
//!              [str8 client_order_id][str8 orig_client_order_id][replace_change]
//!
//! replace_change [u8 1][i64 mantissa][u8 scale] | [u8 2][u64 qty]
//! ```
//!
//! - `order_id`: u64 allocated from a system range. It identifies the order for a new
//!   request or the cancel/replace request itself. The order service uses it as an
//!   idempotency key and ignores retransmissions with the same ID.
//! - `orig_order_id`: ID of the original order being canceled or replaced (the original FIX tag 37).
//! - `market`: Zero asks the order service to classify the market.
//! - `client_order_id`: ClOrdID the account service assigned to this message
//!   ([`crate::clordid`]): `N...` for a new order, `C...` or `R...` for the cancel or replace
//!   request itself; used directly in report tag 11.
//! - `orig_client_order_id`: ClOrdID of the original new order, used directly in report tag 41.

use super::client::{self, decode_market, decode_ord_type, decode_side, decode_tif, validate_price_and_qty};
use super::codec::{validate_client_order_id, Reader, ReplaceChange, WireError, WriteExt};
use crate::account_id::FullAccount;
use crate::market::{Market, Price};
use crate::order_types::{OrdType, Side, TimeInForce};

/// Message type in the first payload byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum OrderMsgType {
    /// New order.
    New = 0x01,
    /// Cancel request.
    Cancel = 0x02,
    /// Replace request.
    Replace = 0x03,
}

/// New order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrderNew {
    /// Order ID.
    pub order_id: u64,
    /// Account.
    pub full_account: FullAccount,
    /// ClOrdID assigned by account.
    pub client_order_id: String,
    /// Market; `None` lets the order service classify it.
    pub market: Option<Market>,
    /// Instrument symbol.
    pub symbol: String,
    /// Order side.
    pub side: Side,
    /// Order type.
    pub ord_type: OrdType,
    /// Time in force.
    pub tif: TimeInForce,
    /// Price; market orders use `(0, 0)`.
    pub price: Price,
    /// Quantity.
    pub qty: u64,
}

impl OrderNew {
    /// Combines a client new order with its allocated `order_id` and assigned ClOrdID.
    pub fn from_client(order_id: u64, client_order_id: String, o: &client::NewOrder) -> Self {
        Self {
            order_id,
            full_account: o.full_account,
            client_order_id,
            market: o.market,
            symbol: o.symbol.clone(),
            side: o.side,
            ord_type: o.ord_type,
            tif: o.tif,
            price: o.price,
            qty: o.qty,
        }
    }
}

/// Cancel request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrderCancel {
    /// ID of this cancel request.
    pub order_id: u64,
    /// Original order ID.
    pub orig_order_id: u64,
    /// Account.
    pub full_account: FullAccount,
    /// ClOrdID assigned to the cancel request.
    pub client_order_id: String,
    /// ClOrdID of the original new order.
    pub orig_client_order_id: String,
}

/// Replace request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrderReplace {
    /// ID of this replace request.
    pub order_id: u64,
    /// Original order ID.
    pub orig_order_id: u64,
    /// Account.
    pub full_account: FullAccount,
    /// ClOrdID assigned to the replace request.
    pub client_order_id: String,
    /// ClOrdID of the original new order.
    pub orig_client_order_id: String,
    /// New price or quantity.
    pub change: ReplaceChange,
}

/// K5 order message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OrderRequest {
    /// New order.
    New(OrderNew),
    /// Cancel request.
    Cancel(OrderCancel),
    /// Replace request.
    Replace(OrderReplace),
}

impl OrderRequest {
    /// Message type.
    pub fn msg_type(&self) -> OrderMsgType {
        match self {
            OrderRequest::New(_) => OrderMsgType::New,
            OrderRequest::Cancel(_) => OrderMsgType::Cancel,
            OrderRequest::Replace(_) => OrderMsgType::Replace,
        }
    }

    /// Request ID (idempotency key).
    pub fn order_id(&self) -> u64 {
        match self {
            OrderRequest::New(m) => m.order_id,
            OrderRequest::Cancel(m) => m.order_id,
            OrderRequest::Replace(m) => m.order_id,
        }
    }

    /// Account.
    pub fn full_account(&self) -> &FullAccount {
        match self {
            OrderRequest::New(m) => &m.full_account,
            OrderRequest::Cancel(m) => &m.full_account,
            OrderRequest::Replace(m) => &m.full_account,
        }
    }

    /// Encodes an envelope payload.
    pub fn encode(&self) -> Result<Vec<u8>, WireError> {
        let mut out = Vec::with_capacity(96);
        out.put_u8(self.msg_type() as u8);
        match self {
            OrderRequest::New(m) => {
                if m.order_id == 0 {
                    return Err(WireError::invalid("order_id", "must not be 0"));
                }
                validate_client_order_id("client_order_id", &m.client_order_id)?;
                super::codec::validate_symbol(&m.symbol)?;
                validate_price_and_qty(m.ord_type, &m.price, m.qty)?;
                out.put_u64(m.order_id);
                out.put_full_account(&m.full_account);
                out.put_str_u8("client_order_id", &m.client_order_id)?;
                out.put_u8(Market::encode_selector(m.market));
                out.put_str_u8("symbol", &m.symbol)?;
                out.put_u8(m.side.as_u8());
                out.put_u8(m.ord_type.as_u8());
                out.put_u8(m.tif.as_u8());
                out.put_price(&m.price);
                out.put_u64(m.qty);
            }
            OrderRequest::Cancel(m) => {
                encode_amend_head(
                    &mut out,
                    m.order_id,
                    m.orig_order_id,
                    &m.full_account,
                    &m.client_order_id,
                    &m.orig_client_order_id,
                )?;
            }
            OrderRequest::Replace(m) => {
                encode_amend_head(
                    &mut out,
                    m.order_id,
                    m.orig_order_id,
                    &m.full_account,
                    &m.client_order_id,
                    &m.orig_client_order_id,
                )?;
                m.change.encode(&mut out);
            }
        }
        Ok(out)
    }

    /// Decodes an envelope payload.
    pub fn decode(buf: &[u8]) -> Result<Self, WireError> {
        let mut r = Reader::new(buf);
        let msg = match r.u8()? {
            0x01 => {
                let order_id = nonzero(r.u64()?, "order_id")?;
                let full_account = r.full_account()?;
                let client_order_id = r.client_order_id("client_order_id")?;
                let market = decode_market(r.u8()?)?;
                let symbol = r.symbol()?;
                let side = decode_side(r.u8()?)?;
                let ord_type = decode_ord_type(r.u8()?)?;
                let tif = decode_tif(r.u8()?)?;
                let price = r.price("price")?;
                let qty = r.u64()?;
                validate_price_and_qty(ord_type, &price, qty)?;
                OrderRequest::New(OrderNew {
                    order_id,
                    full_account,
                    client_order_id,
                    market,
                    symbol,
                    side,
                    ord_type,
                    tif,
                    price,
                    qty,
                })
            }
            0x02 => {
                let (order_id, orig_order_id, full_account, client_order_id, orig_client_order_id) =
                    decode_amend_head(&mut r)?;
                OrderRequest::Cancel(OrderCancel {
                    order_id,
                    orig_order_id,
                    full_account,
                    client_order_id,
                    orig_client_order_id,
                })
            }
            0x03 => {
                let (order_id, orig_order_id, full_account, client_order_id, orig_client_order_id) =
                    decode_amend_head(&mut r)?;
                let change = ReplaceChange::decode(&mut r)?;
                OrderRequest::Replace(OrderReplace {
                    order_id,
                    orig_order_id,
                    full_account,
                    client_order_id,
                    orig_client_order_id,
                    change,
                })
            }
            other => {
                return Err(WireError::UnknownType(other));
            }
        };
        r.finish()?;
        Ok(msg)
    }
}

fn nonzero(v: u64, field: &'static str) -> Result<u64, WireError> {
    if v == 0 {
        Err(WireError::invalid(field, "must not be 0"))
    } else {
        Ok(v)
    }
}

fn encode_amend_head(
    out: &mut Vec<u8>,
    order_id: u64,
    orig_order_id: u64,
    fa: &FullAccount,
    cl: &str,
    orig_cl: &str,
) -> Result<(), WireError> {
    nonzero(order_id, "order_id")?;
    nonzero(orig_order_id, "orig_order_id")?;
    validate_client_order_id("client_order_id", cl)?;
    validate_client_order_id("orig_client_order_id", orig_cl)?;
    out.put_u64(order_id);
    out.put_u64(orig_order_id);
    out.put_full_account(fa);
    out.put_str_u8("client_order_id", cl)?;
    out.put_str_u8("orig_client_order_id", orig_cl)
}

type AmendHead = (u64, u64, FullAccount, String, String);

fn decode_amend_head(r: &mut Reader<'_>) -> Result<AmendHead, WireError> {
    let order_id = nonzero(r.u64()?, "order_id")?;
    let orig_order_id = nonzero(r.u64()?, "orig_order_id")?;
    let full_account = r.full_account()?;
    let client_order_id = r.client_order_id("client_order_id")?;
    let orig_client_order_id = r.client_order_id("orig_client_order_id")?;
    Ok((
        order_id,
        orig_order_id,
        full_account,
        client_order_id,
        orig_client_order_id,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fa() -> FullAccount {
        "A0010000001".parse().unwrap()
    }

    fn new_order() -> OrderNew {
        OrderNew {
            order_id: 100001,
            full_account: fa(),
            client_order_id: "CL-1".into(),
            market: None,
            symbol: "EURUSD".into(),
            side: Side::Sell,
            ord_type: OrdType::Limit,
            tif: TimeInForce::Fok,
            price: Price::new(108345, 5).unwrap(),
            qty: 250_000,
        }
    }

    fn round_trip(req: OrderRequest) {
        let bytes = req.encode().unwrap();
        assert_eq!(bytes[0], req.msg_type() as u8);
        assert_eq!(OrderRequest::decode(&bytes).unwrap(), req);
    }

    #[test]
    fn round_trips() {
        round_trip(OrderRequest::New(new_order()));
        let mut cna = new_order();
        cna.market = Some(Market::CnA);
        cna.symbol = "600519".into();
        cna.ord_type = OrdType::Market;
        cna.price = Price::ZERO;
        round_trip(OrderRequest::New(cna));
        round_trip(OrderRequest::Cancel(OrderCancel {
            order_id: 100002,
            orig_order_id: 100001,
            full_account: fa(),
            client_order_id: "CX-1".into(),
            orig_client_order_id: "CL-1".into(),
        }));
        round_trip(OrderRequest::Replace(OrderReplace {
            order_id: 100003,
            orig_order_id: 100001,
            full_account: fa(),
            client_order_id: "RP-1".into(),
            orig_client_order_id: "CL-1".into(),
            change: ReplaceChange::Price(Price::new(108400, 5).unwrap()),
        }));
    }

    #[test]
    fn layout_of_new_order_head() {
        let bytes = OrderRequest::New(new_order()).encode().unwrap();
        assert_eq!(bytes[0], 0x01);
        assert_eq!(&bytes[1..9], &100001u64.to_be_bytes());
        assert_eq!(&bytes[9..20], b"A0010000001");
    }

    #[test]
    fn accessors_and_from_client() {
        let c = client::NewOrder {
            full_account: fa(),
            client_ref: 9,
            market: Some(Market::Fx),
            symbol: "USDJPY".into(),
            side: Side::Buy,
            ord_type: OrdType::Limit,
            tif: TimeInForce::Day,
            price: Price::new(151234, 3).unwrap(),
            qty: 1000,
        };
        let req = OrderRequest::New(OrderNew::from_client(7, "Nrcrr9idbTdz".into(), &c));
        assert_eq!(req.order_id(), 7);
        assert_eq!(req.full_account(), &fa());
        let OrderRequest::New(n) = req else {
            panic!("expected a new order");
        };
        assert_eq!(
            (n.client_order_id.as_str(), n.symbol.as_str(), n.qty),
            ("Nrcrr9idbTdz", "USDJPY", 1000)
        );
    }

    #[test]
    fn rejects_invalid() {
        let mut o = new_order();
        o.order_id = 0;
        assert!(OrderRequest::New(o).encode().is_err());
        assert!(matches!(OrderRequest::decode(&[0x09]), Err(WireError::UnknownType(9))));
        let mut bytes = OrderRequest::New(new_order()).encode().unwrap();
        bytes.push(0);
        assert!(matches!(OrderRequest::decode(&bytes), Err(WireError::TrailingBytes(1))));
    }
}
