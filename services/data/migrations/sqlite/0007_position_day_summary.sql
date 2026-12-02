-- The summary of the day of the PnL nodes (SQLite).
--
-- market_value is the signed value of a row's position at its mark (the close on is_final rows),
-- on every level. Rows of the total, a fund, or an account (levels 0 to 2) carry the summary of
-- their day: the cash of the node's accounts in the row's currency (cash_transfers, the cash
-- allocated minus the cash recalled; cash_flows, the cash the A-share fills moved, sells minus
-- buys minus fee and tax; cash, cash_transfers + cash_flows plus the FX PnL realized since first
-- booked), NULL when none of the accounts has a cash record; the day's fills of the node's tracks,
-- each track's matched against each other first in, first out, added up (intraday_realized, the
-- round trips' sell notional minus their buy notional; intraday_unrealized, the unmatched rest at
-- each track's mark, open quantity x mark - open notional; both gross of fee and tax;
-- intraday_partial 1 when a track that traded that day no longer kept every fill of it, whose
-- share is then left out, 0 otherwise); and session_open, 1 when the row's trading day is a
-- trading day of its market by kunlun-position's trading calendar (a trading weekday that is not
-- a holiday), 0 when it is not. The cash, intraday, and session columns are NULL on symbol and
-- order rows, and every column is NULL on rows written before this migration. Money is exact
-- decimal strings. SQLite adds one column per ALTER TABLE.

ALTER TABLE position_pnl ADD COLUMN market_value TEXT NULL;
ALTER TABLE position_pnl ADD COLUMN cash_transfers TEXT NULL;
ALTER TABLE position_pnl ADD COLUMN cash_flows TEXT NULL;
ALTER TABLE position_pnl ADD COLUMN cash TEXT NULL;
ALTER TABLE position_pnl ADD COLUMN intraday_realized TEXT NULL;
ALTER TABLE position_pnl ADD COLUMN intraday_unrealized TEXT NULL;
ALTER TABLE position_pnl ADD COLUMN intraday_partial INTEGER NULL;
ALTER TABLE position_pnl ADD COLUMN session_open INTEGER NULL;

ALTER TABLE position_pnl_history ADD COLUMN market_value TEXT NULL;
ALTER TABLE position_pnl_history ADD COLUMN cash_transfers TEXT NULL;
ALTER TABLE position_pnl_history ADD COLUMN cash_flows TEXT NULL;
ALTER TABLE position_pnl_history ADD COLUMN cash TEXT NULL;
ALTER TABLE position_pnl_history ADD COLUMN intraday_realized TEXT NULL;
ALTER TABLE position_pnl_history ADD COLUMN intraday_unrealized TEXT NULL;
ALTER TABLE position_pnl_history ADD COLUMN intraday_partial INTEGER NULL;
ALTER TABLE position_pnl_history ADD COLUMN session_open INTEGER NULL;
