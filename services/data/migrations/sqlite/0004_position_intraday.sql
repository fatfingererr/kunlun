-- The day's fills of each position track matched against each other (SQLite).
--
-- kunlun-position matches the day's fills of a track (account x symbol x trade class) against
-- each other, first in, first out, in ExecID order, whatever the track held at the open: the
-- matched shares are the day's round trips (intraday_round_qty, with the notionals of their buys
-- and sells), the rest of the day's fills is all on one side (intraday_open_qty, signed, + bought,
-- - sold, with its signed notional intraday_open_cost). Amounts are notionals gross of fee and
-- tax, exact decimal strings. Only symbol rows (level 3) carry them; they are NULL on other
-- levels, on rows written before this migration, and when the service no longer kept every fill
-- of the day. SQLite adds one column per ALTER TABLE.

ALTER TABLE position_pnl ADD COLUMN intraday_round_qty INTEGER NULL;
ALTER TABLE position_pnl ADD COLUMN intraday_round_buy_amt TEXT NULL;
ALTER TABLE position_pnl ADD COLUMN intraday_round_sell_amt TEXT NULL;
ALTER TABLE position_pnl ADD COLUMN intraday_open_qty INTEGER NULL;
ALTER TABLE position_pnl ADD COLUMN intraday_open_cost TEXT NULL;

ALTER TABLE position_pnl_history ADD COLUMN intraday_round_qty INTEGER NULL;
ALTER TABLE position_pnl_history ADD COLUMN intraday_round_buy_amt TEXT NULL;
ALTER TABLE position_pnl_history ADD COLUMN intraday_round_sell_amt TEXT NULL;
ALTER TABLE position_pnl_history ADD COLUMN intraday_open_qty INTEGER NULL;
ALTER TABLE position_pnl_history ADD COLUMN intraday_open_cost TEXT NULL;
