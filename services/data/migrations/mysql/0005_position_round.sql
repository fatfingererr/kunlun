-- The round of each position track and its liquidation cost (MySQL 8.4).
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
-- lc_qty 0. The established cost of the round is avg_cost. Money and prices are DECIMAL(38,10),
-- quantities BIGINT. Only symbol rows (level 3) carry them; they are NULL on other levels, on rows
-- written before this migration, and when the track has neither a running round nor a round that
-- ended that trading day. sqlx applies each migration once; each ALTER adds its columns in one
-- statement.

ALTER TABLE position_pnl
  ADD COLUMN round_since_day INT            NULL,
  ADD COLUMN lc              DECIMAL(38,10) NULL,
  ADD COLUMN lc_qty          BIGINT         NULL,
  ADD COLUMN lc_amt          DECIMAL(38,10) NULL,
  ADD COLUMN lc_fee          DECIMAL(38,10) NULL,
  ADD COLUMN lc_tax          DECIMAL(38,10) NULL,
  ADD COLUMN ended_lc        DECIMAL(38,10) NULL,
  ADD COLUMN ended_qty       BIGINT         NULL;

ALTER TABLE position_pnl_history
  ADD COLUMN round_since_day INT            NULL,
  ADD COLUMN lc              DECIMAL(38,10) NULL,
  ADD COLUMN lc_qty          BIGINT         NULL,
  ADD COLUMN lc_amt          DECIMAL(38,10) NULL,
  ADD COLUMN lc_fee          DECIMAL(38,10) NULL,
  ADD COLUMN lc_tax          DECIMAL(38,10) NULL,
  ADD COLUMN ended_lc        DECIMAL(38,10) NULL,
  ADD COLUMN ended_qty       BIGINT         NULL;
