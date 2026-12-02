//! The columns a tab shows: each table's columns by a fixed English name, the ones hidden in the
//! tab's `设置` menu ([`HiddenColumns`]), and how they are named where they are kept for the account
//! ([`super::column_store`]; [`HiddenColumns::from_items`], [`HiddenColumns::items`]).
//!
//! Each hidden column is named `table.column` (`positions.weight`), in the order of [`Table::ALL`]
//! and of each table's columns; none shows every column. What is hidden is named, so a column a
//! later version adds is shown.
//! Each table has a column that cannot be hidden ([`Table::fixed`]): the instrument of the orders,
//! positions and plan, the currency of the funds, the message of the notifications; the summary of
//! the positions tab may be hidden as a whole.

use std::collections::BTreeSet;

/// A table whose columns can be hidden.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Table {
    /// The orders tab
    Orders,
    /// The summary above the positions table
    Summary,
    /// The positions table
    Positions,
    /// The plan tab; its risk columns are drawn only with a risk plan
    Plan,
    /// The funds tab
    Funds,
    /// The notifications tab
    Notices,
}

/// The orders table's columns.
pub const ORDER_COLUMNS: [&str; 11] = [
    "actions",
    "status",
    "instrument",
    "side",
    "price",
    "qty",
    "amount",
    "avg_price",
    "market",
    "order_id",
    "time",
];

/// The summary's figures.
pub const SUMMARY_COLUMNS: [&str; 16] = [
    "cash",
    "market_value",
    "exposure",
    "equity",
    "unrealized_prior",
    "realized_prior",
    "baseline",
    "unrealized_day",
    "realized_day",
    "charges",
    "trading",
    "pnl_day",
    "pnl",
    "pnl_pct",
    "mdd",
    "recovery",
];

/// The positions table's columns.
pub const POSITION_COLUMNS: [&str; 21] = [
    "actions",
    "instrument",
    "qty",
    "weight",
    "value",
    "avg_cost",
    "liq_cost",
    "mark",
    "spread",
    "unrealized_prior",
    "realized_prior",
    "baseline",
    "unrealized_day",
    "realized_day",
    "charges",
    "trading",
    "pnl_day",
    "pnl",
    "pnl_pct",
    "mdd",
    "recovery",
];

/// The plan table's columns, its risk columns ([`PLAN_RISK_COLUMNS`]) included.
pub const PLAN_COLUMNS: [&str; 14] = [
    "actions",
    "instrument",
    "qty",
    "prev_close",
    "range",
    "level",
    "target",
    "target_amount",
    "traded",
    "target_qty",
    "traded_qty",
    "done",
    "working_rate",
    "aim_rate",
];

/// The plan's risk columns, drawn only with a risk plan; the target columns follow them.
pub const PLAN_RISK_COLUMNS: [&str; 2] = ["range", "level"];

/// The plan's target columns, its last ones.
pub const PLAN_TARGET_COLUMNS: [&str; 8] = [
    "target",
    "target_amount",
    "traded",
    "target_qty",
    "traded_qty",
    "done",
    "working_rate",
    "aim_rate",
];

/// The funds table's columns.
pub const FUND_COLUMNS: [&str; 4] = ["ccy", "limit", "used", "remaining"];

/// The notifications table's columns.
pub const NOTICE_COLUMNS: [&str; 4] = ["time", "message", "order_id", "order"];

impl Table {
    /// Every table, in the order of the items kept.
    pub const ALL: [Table; 6] = [
        Table::Orders,
        Table::Summary,
        Table::Positions,
        Table::Plan,
        Table::Funds,
        Table::Notices,
    ];

    /// The table's name in the items kept.
    pub const fn name(self) -> &'static str {
        match self {
            Table::Orders => "orders",
            Table::Summary => "summary",
            Table::Positions => "positions",
            Table::Plan => "plan",
            Table::Funds => "funds",
            Table::Notices => "notices",
        }
    }

    /// The table's columns, in order.
    pub const fn columns(self) -> &'static [&'static str] {
        match self {
            Table::Orders => &ORDER_COLUMNS,
            Table::Summary => &SUMMARY_COLUMNS,
            Table::Positions => &POSITION_COLUMNS,
            Table::Plan => &PLAN_COLUMNS,
            Table::Funds => &FUND_COLUMNS,
            Table::Notices => &NOTICE_COLUMNS,
        }
    }

    /// The column that is always shown; the summary has none.
    pub const fn fixed(self) -> Option<&'static str> {
        match self {
            Table::Orders | Table::Positions | Table::Plan => Some("instrument"),
            Table::Summary => None,
            Table::Funds => Some("ccy"),
            Table::Notices => Some("message"),
        }
    }

    /// The column `name` of the table as its own `&'static str`, if it has one.
    fn column(self, name: &str) -> Option<&'static str> {
        self.columns().iter().copied().find(|c| *c == name)
    }
}

/// The columns hidden in the tabs' `设置` menus.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HiddenColumns {
    hidden: BTreeSet<(Table, &'static str)>,
}

impl HiddenColumns {
    /// Reads the `items` kept, `table.column` each: the hidden columns, and the items that name no
    /// column that can be hidden (an unknown table or column, a fixed column), which are left out.
    pub fn from_items<'a>(items: impl IntoIterator<Item = &'a str>) -> (HiddenColumns, Vec<String>) {
        let mut out = HiddenColumns::default();
        let mut unknown = Vec::new();
        for item in items.into_iter().map(str::trim).filter(|i| !i.is_empty()) {
            let found = item.split_once('.').and_then(|(table, column)| {
                let table = Table::ALL.into_iter().find(|t| t.name() == table)?;
                table
                    .column(column)
                    .filter(|c| table.fixed() != Some(c))
                    .map(|c| (table, c))
            });
            match found {
                Some(key) => {
                    out.hidden.insert(key);
                }
                None => unknown.push(item.to_string()),
            }
        }
        (out, unknown)
    }

    /// The items to keep: the hidden columns as `table.column`, in the order of [`Table::ALL`] and
    /// of each table's columns; none when every column is shown.
    pub fn items(&self) -> Vec<String> {
        Table::ALL
            .into_iter()
            .flat_map(|table| {
                table
                    .columns()
                    .iter()
                    .filter(move |c| self.hidden.contains(&(table, **c)))
                    .map(move |c| format!("{}.{c}", table.name()))
            })
            .collect()
    }

    /// [`HiddenColumns::items`] separated by commas, for the log; empty when every column is shown.
    pub fn value(&self) -> String {
        self.items().join(",")
    }

    /// Whether `table` shows `column`.
    pub fn shown(&self, table: Table, column: &str) -> bool {
        !self.hidden.iter().any(|(t, c)| *t == table && *c == column)
    }

    /// Whether each of `columns` of `table` is shown, in their order.
    pub fn mask(&self, table: Table, columns: &[&str]) -> Vec<bool> {
        columns.iter().map(|c| self.shown(table, c)).collect()
    }

    /// Whether `table` hides any column.
    pub fn any_hidden(&self, table: Table) -> bool {
        self.hidden.iter().any(|(t, _)| *t == table)
    }

    /// Shows or hides `column` of `table`; returns whether that changed anything. A fixed column
    /// and a name the table has no column of are left alone.
    pub fn set(&mut self, table: Table, column: &str, shown: bool) -> bool {
        let Some(column) = table.column(column).filter(|c| table.fixed() != Some(c)) else {
            return false;
        };
        if shown {
            self.hidden.remove(&(table, column))
        } else {
            self.hidden.insert((table, column))
        }
    }

    /// Shows every column of `table`; returns whether any was hidden.
    pub fn show_all(&mut self, table: Table) -> bool {
        let before = self.hidden.len();
        self.hidden.retain(|(t, _)| *t != table);
        self.hidden.len() != before
    }
}

/// The items of `items` whose place in `shown` is `true`, in order; one past the end of `shown`
/// is kept.
pub fn pick<T: Clone>(items: &[T], shown: &[bool]) -> Vec<T> {
    items
        .iter()
        .enumerate()
        .filter(|(i, _)| shown.get(*i).copied().unwrap_or(true))
        .map(|(_, x)| x.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_items_kept_name_the_hidden_columns_in_table_order() {
        let mut h = HiddenColumns::default();
        assert_eq!(h.value(), "", "every column shown");
        assert!(h.set(Table::Plan, "traded", false));
        assert!(h.set(Table::Positions, "weight", false));
        assert!(h.set(Table::Positions, "actions", false));
        assert!(h.set(Table::Summary, "cash", false));
        assert!(!h.set(Table::Positions, "weight", false), "already hidden");
        assert_eq!(h.value(), "summary.cash,positions.actions,positions.weight,plan.traded");
        assert_eq!(
            h.items(),
            ["summary.cash", "positions.actions", "positions.weight", "plan.traded"]
        );
        assert_eq!(
            HiddenColumns::from_items(h.items().iter().map(String::as_str)),
            (h.clone(), vec![])
        );
        assert!(!h.shown(Table::Positions, "weight") && h.shown(Table::Plan, "weight"));
        assert_eq!(
            h.mask(Table::Positions, &POSITION_COLUMNS[..4]),
            [false, true, true, false]
        );
        assert!(h.set(Table::Positions, "weight", true));
        assert_eq!(h.value(), "summary.cash,positions.actions,plan.traded");
        assert!(h.show_all(Table::Positions) && !h.show_all(Table::Positions));
        assert!(!h.any_hidden(Table::Positions) && h.any_hidden(Table::Plan));
        assert_eq!(h.value(), "summary.cash,plan.traded");
    }

    #[test]
    fn a_fixed_or_unknown_column_is_never_hidden() {
        let mut h = HiddenColumns::default();
        for table in [Table::Orders, Table::Positions, Table::Plan] {
            assert_eq!(table.fixed(), Some("instrument"));
            assert!(!h.set(table, "instrument", false));
        }
        assert!(!h.set(Table::Funds, "ccy", false) && !h.set(Table::Notices, "message", false));
        assert!(!h.set(Table::Funds, "weight", false), "not a column of the funds");
        assert_eq!(h, HiddenColumns::default());
        let (read, unknown) = HiddenColumns::from_items(
            " orders.market , orders.instrument,,positions.nope,charts.x,weight,funds.used ".split(','),
        );
        assert_eq!(read.value(), "orders.market,funds.used");
        assert_eq!(unknown, ["orders.instrument", "positions.nope", "charts.x", "weight"]);
    }

    #[test]
    fn every_table_names_its_columns_once() {
        for table in Table::ALL {
            let cols = table.columns();
            let unique: BTreeSet<_> = cols.iter().collect();
            assert_eq!(unique.len(), cols.len(), "{table:?}");
            assert!(table.fixed().is_none_or(|f| cols.contains(&f)), "{table:?}");
            assert!(
                cols.iter()
                    .all(|c| c.chars().all(|ch| ch.is_ascii_lowercase() || ch == '_')),
                "{table:?}"
            );
        }
        assert_eq!(
            PLAN_COLUMNS[PLAN_COLUMNS.len() - 10..PLAN_COLUMNS.len() - 8],
            PLAN_RISK_COLUMNS,
            "the risk columns, then the target ones"
        );
        assert_eq!(PLAN_COLUMNS[PLAN_COLUMNS.len() - 8..], PLAN_TARGET_COLUMNS);
    }

    #[test]
    fn pick_keeps_the_items_shown() {
        assert_eq!(pick(&["a", "b", "c"], &[true, false, true]), ["a", "c"]);
        assert_eq!(pick(&["a", "b", "c"], &[false]), ["b", "c"], "past the end: kept");
    }
}
