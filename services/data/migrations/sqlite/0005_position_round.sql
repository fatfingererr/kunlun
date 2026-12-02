-- The round of each position track and its liquidation cost (SQLite).
--
-- kunlun-position follows each track (account x symbol x trade class) in rounds: a round runs from
-- the fill or lot that opens a position from flat to the close that brings it back to flat. A
-- symbol row carries the running round: round_since_day, the trading day (YYYYMMDD) it started,
-- 0 for a position held before tracking started; its closes (lc_qty shares, lc_amt their notional
-- without charges, lc_fee and lc_tax their charges); and lc, its liquidation cost, the closes net
-- of their fee and tax per share (a long round receives lc_amt - lc_fee - lc_tax, a short round
-- pays lc_amt + lc_fee + lc_tax), NULL without closes. ended_lc and ended_qty are the liquidation
-- cost and closed quantity of the last round that ended on the row's trading day (NULL and 0 when
-- none did). A flat track (qty 0) whose round ended that day has round_since_day 0, lc NULL and
-- lc_qty 0. The established cost of the round is avg_cost. Money and prices are exact decimal
-- strings (lc and ended_lc cut to ten decimal places), quantities integers. Only symbol rows
-- (level 3) carry them; they are NULL on other levels, on rows written before this migration, and
-- when the track has neither a running round nor a round that ended that trading day. SQLite adds
-- one column per ALTER TABLE.

ALTER TABLE position_pnl ADD COLUMN round_since_day INTEGER NULL;
ALTER TABLE position_pnl ADD COLUMN lc TEXT NULL;
ALTER TABLE position_pnl ADD COLUMN lc_qty INTEGER NULL;
ALTER TABLE position_pnl ADD COLUMN lc_amt TEXT NULL;
ALTER TABLE position_pnl ADD COLUMN lc_fee TEXT NULL;
ALTER TABLE position_pnl ADD COLUMN lc_tax TEXT NULL;
ALTER TABLE position_pnl ADD COLUMN ended_lc TEXT NULL;
ALTER TABLE position_pnl ADD COLUMN ended_qty INTEGER NULL;

ALTER TABLE position_pnl_history ADD COLUMN round_since_day INTEGER NULL;
ALTER TABLE position_pnl_history ADD COLUMN lc TEXT NULL;
ALTER TABLE position_pnl_history ADD COLUMN lc_qty INTEGER NULL;
ALTER TABLE position_pnl_history ADD COLUMN lc_amt TEXT NULL;
ALTER TABLE position_pnl_history ADD COLUMN lc_fee TEXT NULL;
ALTER TABLE position_pnl_history ADD COLUMN lc_tax TEXT NULL;
ALTER TABLE position_pnl_history ADD COLUMN ended_lc TEXT NULL;
ALTER TABLE position_pnl_history ADD COLUMN ended_qty INTEGER NULL;
