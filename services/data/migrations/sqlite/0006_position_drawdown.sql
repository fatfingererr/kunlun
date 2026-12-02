-- The drawdown of every PnL node and the denominator of its percentage (SQLite).
--
-- kunlun-position keeps a drawdown window of the P&L to date (cum_realized + unrealized) for every
-- position track (account x symbol x trade class), account, fund, and total, per market and
-- currency: dd_since_day, the trading day (YYYYMMDD) the window started; dd_base, the P&L to date
-- at its start; dd_peak, the highest P&L to date of the window; mdd, the largest fall from it
-- (>= 0). dd_peak and mdd include the row's own point: the close on is_final rows, the row's mark
-- on live rows and history samples. A track's window is its round: it starts when the position
-- leaves zero (at the P&L to date of that moment) and ends when the position is back at zero.
-- Accounts, funds, and the total never reset; their window starts at their first close, and so
-- does that of a held position that has none. mdd_capital is the denominator of the max
-- drawdown percentage mdd / mdd_capital: the account's net cash allocations (transfers) in the
-- row's currency (a symbol row takes its account's), their sum over the accounts of a fund or of
-- the total; NULL without a cash record. ended_mdd and ended_round_pnl are the max drawdown and
-- the P&L (the P&L to date at its end minus that at its start) of the round that ended on the
-- row's trading day (symbol rows; NULL when none did). The window columns are NULL while a node
-- has no window, and every column is NULL on order rows, on rows written before this migration,
-- and when a node has neither a window nor a round that ended that trading day. Money is exact
-- decimal strings. SQLite adds one column per ALTER TABLE.

ALTER TABLE position_pnl ADD COLUMN dd_since_day INTEGER NULL;
ALTER TABLE position_pnl ADD COLUMN dd_base TEXT NULL;
ALTER TABLE position_pnl ADD COLUMN dd_peak TEXT NULL;
ALTER TABLE position_pnl ADD COLUMN mdd TEXT NULL;
ALTER TABLE position_pnl ADD COLUMN mdd_capital TEXT NULL;
ALTER TABLE position_pnl ADD COLUMN ended_mdd TEXT NULL;
ALTER TABLE position_pnl ADD COLUMN ended_round_pnl TEXT NULL;

ALTER TABLE position_pnl_history ADD COLUMN dd_since_day INTEGER NULL;
ALTER TABLE position_pnl_history ADD COLUMN dd_base TEXT NULL;
ALTER TABLE position_pnl_history ADD COLUMN dd_peak TEXT NULL;
ALTER TABLE position_pnl_history ADD COLUMN mdd TEXT NULL;
ALTER TABLE position_pnl_history ADD COLUMN mdd_capital TEXT NULL;
ALTER TABLE position_pnl_history ADD COLUMN ended_mdd TEXT NULL;
ALTER TABLE position_pnl_history ADD COLUMN ended_round_pnl TEXT NULL;
