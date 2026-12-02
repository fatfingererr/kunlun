//! Route key: the three dimensions needed to decide which downstream endpoint an
//! order is sent to.
//!
//! The three dimensions are account (full_account), order class ([`OrderClass`]),
//! and market ([`Market`]). Market reuses [`crate::market::Market`]; the config
//! file literals are `fx` / `cna`.

pub use crate::market::Market;

/// Order class.
///
/// Carried as an enum rather than a bare `u8` so that "a route rule written with
/// the wrong class" is caught at compile time. All orders are currently
/// [`OrderClass::Basic`]; other class codes are reserved for future order types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OrderClass {
    /// Regular order (class code 0)
    Basic,
    /// Other class codes
    Other(u8),
}

impl OrderClass {
    /// Constructs from a class code.
    pub fn from_code(code: u8) -> Self {
        match code {
            0 => OrderClass::Basic,
            other => OrderClass::Other(other),
        }
    }

    /// The class code.
    pub fn as_code(self) -> u8 {
        match self {
            OrderClass::Basic => 0,
            OrderClass::Other(v) => v,
        }
    }

    /// Whether this is a non-regular order; the `class = "special"` group in route
    /// rules is decided by this.
    pub fn is_special(self) -> bool {
        !matches!(self, OrderClass::Basic)
    }
}

/// The complete route key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteKey {
    /// 11-character full_account (4-character fund + 7-character account)
    pub full_account: String,
    /// Order class
    pub class: OrderClass,
    /// Market
    pub market: Market,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order_class_round_trips_through_code() {
        for raw in [0u8, 1, 2, 7, 200] {
            assert_eq!(OrderClass::from_code(raw).as_code(), raw);
        }
        assert!(!OrderClass::Basic.is_special());
        assert!(OrderClass::Other(7).is_special());
    }

    #[test]
    fn market_parses_case_insensitively() {
        assert_eq!(Market::parse("fx"), Some(Market::Fx));
        assert_eq!(Market::parse(" CNA "), Some(Market::CnA));
        assert_eq!(Market::parse("xshg"), None);
    }
}
